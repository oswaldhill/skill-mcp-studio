//! Release artifact audit: archive membership, forbidden runtimes, exact CLI
//! paths, signatures/notarization, size budgets and SHA-256 manifests.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::command::{run_checked, CommandSpec, Executor, SystemExecutor};
use crate::util;

const MIB: u64 = 1024 * 1024;
const APP_SIZE_LIMIT: u64 = 80 * MIB;
const CLI_SIZE_LIMIT: u64 = 20 * MIB;
const MAC_EMBEDDED_CLI: &str = "Contents/Resources/binaries/skill-mcp-studio-cli";
const MAC_LOCALE_RESOURCES: [&str; 2] = [
    "Contents/Resources/locale/zh.json",
    "Contents/Resources/locale/en.json",
];

fn macos_internal_mode() -> bool {
    std::env::var("SMS_MACOS_INTERNAL").ok().as_deref() == Some("1")
}

fn windows_internal_mode() -> bool {
    std::env::var("SMS_WINDOWS_INTERNAL").ok().as_deref() == Some("1")
}

fn self_signed_internal_mode() -> bool {
    macos_internal_mode() || windows_internal_mode()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditOptions {
    pub path: PathBuf,
    pub platform: Option<String>,
    pub allow_unsigned_internal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditReport {
    pub platform: String,
    pub release_eligible: bool,
    pub unsigned_internal: bool,
    pub artifacts: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArtifactKind {
    MacApp,
    MacDmg,
    Zip,
    WindowsInstaller,
    WindowsCli,
    UnixCli,
    LinuxDeb,
    LinuxRpm,
    LinuxAppImage,
}

fn usage() -> String {
    "用法: cargo xtask audit-artifacts --path <dir> [--platform <platform>] [--allow-unsigned-internal]"
        .to_string()
}

pub fn parse_args(args: &[String]) -> Result<Option<AuditOptions>, String> {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return Ok(None);
    }
    let mut path: Option<PathBuf> = None;
    let mut platform: Option<String> = None;
    let mut allow_unsigned_internal = false;
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--help" || arg == "-h" {
            return Err(usage());
        }
        if arg == "--allow-unsigned-internal" {
            if allow_unsigned_internal {
                return Err("--allow-unsigned-internal 只能出现一次".to_string());
            }
            allow_unsigned_internal = true;
            index += 1;
            continue;
        }
        let (flag, value) = if arg == "--path" || arg == "--platform" {
            let value = args
                .get(index + 1)
                .ok_or_else(|| format!("{arg} 需要参数"))?;
            index += 2;
            (arg.as_str(), value.as_str())
        } else if let Some(value) = arg.strip_prefix("--path=") {
            index += 1;
            ("--path", value)
        } else if let Some(value) = arg.strip_prefix("--platform=") {
            index += 1;
            ("--platform", value)
        } else {
            return Err(format!("audit-artifacts 未知参数：{arg}\n{}", usage()));
        };
        if flag == "--path" {
            if path.is_some() {
                return Err("--path 只能出现一次".to_string());
            }
            if value.trim().is_empty() {
                return Err("--path 需要非空目录".to_string());
            }
            path = Some(PathBuf::from(value));
        } else {
            if platform.is_some() {
                return Err("--platform 只能出现一次".to_string());
            }
            let canonical = util::canonical_platform(value)?;
            platform = Some(canonical.to_string());
        }
    }
    let path = path.ok_or_else(|| format!("缺少 --path\n{}", usage()))?;
    Ok(Some(AuditOptions {
        path,
        platform,
        allow_unsigned_internal,
    }))
}

fn classify_entry(name: &str, is_dir: bool) -> Option<ArtifactKind> {
    if is_dir {
        return name.ends_with(".app").then_some(ArtifactKind::MacApp);
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".dmg") {
        return Some(ArtifactKind::MacDmg);
    }
    if lower.ends_with(".zip") {
        return Some(ArtifactKind::Zip);
    }
    if lower.ends_with(".msi") {
        return Some(ArtifactKind::WindowsInstaller);
    }
    if lower.ends_with(".deb") {
        return Some(ArtifactKind::LinuxDeb);
    }
    if lower.ends_with(".rpm") {
        return Some(ArtifactKind::LinuxRpm);
    }
    if lower.ends_with(".appimage") {
        return Some(ArtifactKind::LinuxAppImage);
    }
    if lower.ends_with(".exe") {
        if lower.contains("setup") || lower.contains("installer") {
            return Some(ArtifactKind::WindowsInstaller);
        }
        if lower.contains("skill-mcp-studio") {
            return Some(ArtifactKind::WindowsCli);
        }
        return None;
    }
    if name == "skill-mcp-studio-cli" || name.starts_with("skill-mcp-studio-") {
        return Some(ArtifactKind::UnixCli);
    }
    None
}

fn platform_for_kind(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::MacApp | ArtifactKind::MacDmg => "macos-arm64",
        ArtifactKind::WindowsInstaller | ArtifactKind::WindowsCli => "windows-x64",
        ArtifactKind::LinuxDeb | ArtifactKind::LinuxRpm | ArtifactKind::LinuxAppImage => {
            "linux-x64"
        }
        ArtifactKind::Zip | ArtifactKind::UnixCli => "multi",
    }
}

fn kind_allowed_for_platform(kind: ArtifactKind, platform: &str) -> bool {
    match platform {
        "macos-arm64" => matches!(
            kind,
            ArtifactKind::MacApp | ArtifactKind::MacDmg | ArtifactKind::Zip | ArtifactKind::UnixCli
        ),
        "windows-x64" => matches!(
            kind,
            ArtifactKind::WindowsInstaller | ArtifactKind::WindowsCli | ArtifactKind::Zip
        ),
        "linux-x64" => matches!(
            kind,
            ArtifactKind::LinuxDeb
                | ArtifactKind::LinuxRpm
                | ArtifactKind::LinuxAppImage
                | ArtifactKind::UnixCli
                | ArtifactKind::Zip
        ),
        _ => false,
    }
}

fn infer_platform(entries: &[(String, PathBuf, Option<ArtifactKind>)]) -> Result<String, String> {
    let mut candidates = BTreeSet::new();
    for (_, _, kind) in entries {
        if let Some(kind) = kind {
            let platform = platform_for_kind(*kind);
            if platform != "multi" {
                candidates.insert(platform.to_string());
            }
        }
    }
    match candidates.len() {
        0 => util::detect_platform().map(str::to_string),
        1 => Ok(candidates.into_iter().next().unwrap_or_default()),
        _ => Err("发布目录包含多个平台的产物，请显式传入 --platform".to_string()),
    }
}

fn check_size(path: &Path, limit: u64, label: &str, errors: &mut Vec<String>) -> bool {
    let size = if path.is_dir() {
        util::dir_size(path).unwrap_or(u64::MAX)
    } else {
        fs::metadata(path)
            .map(|meta| meta.len())
            .unwrap_or(u64::MAX)
    };
    if size > limit {
        errors.push(format!(
            "{label} 体积为 {:.2} MiB，超过上限 {} MiB",
            size as f64 / MIB as f64,
            limit / MIB
        ));
        false
    } else {
        true
    }
}

fn verify_mac_signature<R: Executor + ?Sized>(
    runner: &R,
    target: &Path,
    deep: bool,
    errors: &mut Vec<String>,
) {
    let mut args = vec!["--verify".to_string()];
    if deep {
        args.extend(["--deep".to_string(), "--strict".to_string()]);
    } else {
        args.push("--strict".to_string());
    }
    args.push("--verbose=2".to_string());
    let spec = CommandSpec::new("codesign")
        .args(args)
        .arg(target.to_string_lossy().into_owned());
    if let Err(error) = run_checked(runner, &spec, "codesign") {
        errors.push(error);
    }
}

fn verify_mac_ticket<R: Executor + ?Sized>(runner: &R, target: &Path, errors: &mut Vec<String>) {
    let spec = CommandSpec::new("xcrun")
        .args(["stapler", "validate", "-v"])
        .arg(target.to_string_lossy().into_owned());
    if let Err(error) = run_checked(runner, &spec, "xcrun stapler") {
        errors.push(error);
    }
}

fn verify_mac_gatekeeper<R: Executor + ?Sized>(runner: &R, app: &Path, errors: &mut Vec<String>) {
    let spec = CommandSpec::new("spctl")
        .args(["--assess", "--type", "execute", "--verbose=4"])
        .arg(app.to_string_lossy().into_owned());
    if let Err(error) = run_checked(runner, &spec, "spctl") {
        errors.push(error);
    }
}

fn verify_windows_signature<R: Executor + ?Sized>(
    runner: &R,
    target: &Path,
    all: bool,
    errors: &mut Vec<String>,
) {
    if windows_internal_mode() {
        let thumbprint = std::env::var("WINDOWS_SIGNER_THUMBPRINT").unwrap_or_default();
        let thumbprint = thumbprint.trim().to_string();
        if thumbprint.len() != 40 || !thumbprint.chars().all(|ch| ch.is_ascii_hexdigit()) {
            errors.push(
                "内部 Windows 审计缺少有效的 WINDOWS_SIGNER_THUMBPRINT（40 位十六进制）"
                    .to_string(),
            );
            return;
        }
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/verify-windows-signature.ps1");
        let spec = CommandSpec::new("powershell.exe")
            .env_remove("PSModulePath")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(script.to_string_lossy().into_owned())
            .arg("-ArtifactPath")
            .arg(target.to_string_lossy().into_owned())
            .args(["-ExpectedThumbprint", &thumbprint, "-Mode", "internal"]);
        if let Err(error) = run_checked(runner, &spec, "PowerShell Authenticode 审计") {
            errors.push(error);
        }
        return;
    }
    let mut args = vec!["verify".to_string(), "/pa".to_string()];
    if all {
        args.push("/all".to_string());
    }
    let spec = CommandSpec::new("signtool")
        .args(args)
        .arg(target.to_string_lossy().into_owned());
    if let Err(error) = run_checked(runner, &spec, "signtool") {
        errors.push(error);
    }
}

fn find_apps(root: &Path) -> Vec<PathBuf> {
    let mut apps = Vec::new();
    fn visit(current: &Path, apps: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                continue;
            }
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".app"))
            {
                apps.push(path);
            } else {
                visit(&path, apps);
            }
        }
    }
    visit(root, &mut apps);
    apps.sort();
    apps
}

fn collect_relative_files(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    fn visit(
        root: &Path,
        current: &Path,
        output: &mut Vec<(String, PathBuf)>,
    ) -> Result<(), String> {
        let entries = fs::read_dir(current)
            .map_err(|error| format!("无法读取 {}：{error}", current.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("无法遍历 {}：{error}", current.display()))?;
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| format!("无法读取 {} 元数据：{error}", path.display()))?;
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                visit(root, &path, output)?;
            } else if metadata.is_file() {
                output.push((util::normalize_relative(root, &path)?, path));
            }
        }
        Ok(())
    }
    let mut output = Vec::new();
    visit(root, root, &mut output)?;
    output.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(output)
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_file())
        .unwrap_or(false)
}

fn audit_macos_app<R: Executor + ?Sized>(
    runner: &R,
    app: &Path,
    label: &str,
    allow_unsigned: bool,
    errors: &mut Vec<String>,
) {
    let main = app.join("Contents/MacOS/skill-mcp-studio");
    let plist = app.join("Contents/Info.plist");
    let cli = app.join(MAC_EMBEDDED_CLI);
    if !is_regular_file(&main) {
        errors.push(format!(
            "{label} 缺少主程序 Contents/MacOS/skill-mcp-studio"
        ));
    }
    if !is_regular_file(&plist) {
        errors.push(format!("{label} 缺少 Contents/Info.plist"));
    }
    if !is_regular_file(&cli) {
        errors.push(format!(
            "{label} 内置 CLI 路径错误，缺少 {MAC_EMBEDDED_CLI}"
        ));
    }
    for relative in MAC_LOCALE_RESOURCES {
        if !is_regular_file(&app.join(relative)) {
            errors.push(format!("{label} 缺少内置语言包 {relative}"));
        }
    }
    let app_small_enough = check_size(app, APP_SIZE_LIMIT, &format!("{label}（App）"), errors);
    if is_regular_file(&cli) {
        check_size(&cli, CLI_SIZE_LIMIT, &format!("{label} 内置 CLI"), errors);
    }
    if let Ok(files) = collect_relative_files(app) {
        for (relative, _) in &files {
            let lower = relative.to_ascii_lowercase();
            if lower.contains("resources/binaries/skill-mcp-studio-cli.exe")
                || lower.contains("resources/resources/binaries/")
            {
                errors.push(format!("{label} 存在错误的内置 CLI 路径：{relative}"));
            }
        }
    }
    if app_small_enough {
        match util::scan_tree_for_forbidden(app) {
            Ok(findings) => {
                errors.extend(findings.into_iter().map(|item| format!("{label}：{item}")))
            }
            Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
        }
    } else {
        errors.push(format!("{label} 超过体积预算，未继续做全量字符串扫描"));
    }
    if !allow_unsigned {
        verify_mac_signature(runner, app, true, errors);
        if !macos_internal_mode() {
            verify_mac_ticket(runner, app, errors);
            verify_mac_gatekeeper(runner, app, errors);
        }
        if is_regular_file(&cli) {
            verify_mac_signature(runner, &cli, false, errors);
        }
    }
}

fn audit_extracted_macos<R: Executor + ?Sized>(
    runner: &R,
    root: &Path,
    label: &str,
    allow_unsigned: bool,
    errors: &mut Vec<String>,
) {
    let apps = find_apps(root);
    if apps.is_empty() {
        errors.push(format!("{label} 解包后缺少 .app"));
    }
    for app in apps {
        let app_label = format!(
            "{label}/{}",
            app.strip_prefix(root)
                .unwrap_or(&app)
                .to_string_lossy()
                .replace('\\', "/")
        );
        audit_macos_app(runner, &app, &app_label, allow_unsigned, errors);
    }
    if check_size(root, APP_SIZE_LIMIT, &format!("{label} 解包内容"), errors) {
        match util::scan_tree_for_forbidden(root) {
            Ok(findings) => {
                errors.extend(findings.into_iter().map(|item| format!("{label}：{item}")))
            }
            Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
        }
    }
}

fn audit_extracted_windows<R: Executor + ?Sized>(
    runner: &R,
    root: &Path,
    archive: Option<&Path>,
    label: &str,
    allow_unsigned: bool,
    errors: &mut Vec<String>,
) {
    let files = match collect_relative_files(root) {
        Ok(files) => files,
        Err(error) => {
            errors.push(format!("{label}：{error}"));
            return;
        }
    };
    let mut main_exe = None;
    let mut cli_paths = Vec::new();
    for (relative, path) in &files {
        let lower = relative.to_ascii_lowercase();
        if lower.ends_with("skill-mcp-studio.exe") {
            main_exe = Some((relative.clone(), path.clone()));
        }
        if lower.ends_with("skill-mcp-studio-cli.exe") {
            cli_paths.push((relative.clone(), path.clone()));
            if lower.contains("resources/binaries/skill-mcp-studio-cli.exe") {
                errors.push(format!(
                    "{label} 存在多余 resources 层：{relative}（应为 <resource_dir>\\binaries\\skill-mcp-studio-cli.exe）"
                ));
            }
        }
    }
    let Some((_, main_path)) = main_exe.as_ref() else {
        errors.push(format!("{label} 缺少主程序 skill-mcp-studio.exe"));
        return;
    };
    let acceptable_cli = cli_paths.iter().find(|(relative, _)| {
        let lower = relative.to_ascii_lowercase();
        lower.ends_with("binaries/skill-mcp-studio-cli.exe")
            && !lower.contains("resources/binaries/skill-mcp-studio-cli.exe")
    });
    if acceptable_cli.is_none() {
        errors.push(format!(
            "{label} 缺少 <resource_dir>\\binaries\\skill-mcp-studio-cli.exe"
        ));
    } else if let Some((_, cli_path)) = acceptable_cli {
        if !check_size(
            cli_path,
            CLI_SIZE_LIMIT,
            &format!("{label} 内置 CLI"),
            errors,
        ) {
            errors.push(format!("{label} 内置 CLI 超过 20 MiB"));
        }
    }
    for (_, cli_path) in &cli_paths {
        check_size(cli_path, CLI_SIZE_LIMIT, &format!("{label} CLI"), errors);
    }
    let extracted_ok = check_size(
        root,
        APP_SIZE_LIMIT,
        &format!("{label} 解包内容（App）"),
        errors,
    );
    if extracted_ok {
        match util::scan_tree_for_forbidden(root) {
            Ok(findings) => {
                errors.extend(findings.into_iter().map(|item| format!("{label}：{item}")))
            }
            Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
        }
    }
    if !allow_unsigned {
        if let Some(archive) = archive {
            verify_windows_signature(runner, archive, true, errors);
        }
        verify_windows_signature(runner, main_path, false, errors);
        for (_, cli_path) in cli_paths {
            verify_windows_signature(runner, &cli_path, false, errors);
        }
    }
}

fn extract_windows_installer<R: Executor + ?Sized>(
    runner: &R,
    installer: &Path,
    dest: &Path,
) -> Result<(), String> {
    let is_msi = installer
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("msi"));
    if is_msi {
        // WiX stores payload files in the embedded CAB under File-table keys
        // (for Tauri: `Path`, `PathFile_*`). 7-Zip cannot reconstruct the
        // installed directory layout from the MSI tables, so an administrative
        // install image is required to audit the real filenames and paths.
        let spec = CommandSpec::new("msiexec").args([
            "/a".to_string(),
            installer.to_string_lossy().into_owned(),
            "/qn".to_string(),
            format!("TARGETDIR={}", dest.display()),
        ]);
        run_checked(runner, &spec, "msiexec").map(|_| ())
    } else {
        let spec = CommandSpec::new("7z")
            .args(["x", "-y"])
            .arg(installer.to_string_lossy().into_owned())
            .arg(format!("-o{}", dest.display()));
        run_checked(runner, &spec, "7z").map(|_| ())
    }
}

fn audit_linux_tree(root: &Path, label: &str, errors: &mut Vec<String>) {
    if !check_size(root, APP_SIZE_LIMIT, &format!("{label} 解包内容"), errors) {
        return;
    }
    match util::scan_tree_for_forbidden(root) {
        Ok(findings) => errors.extend(findings.into_iter().map(|item| format!("{label}：{item}"))),
        Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
    }
    if let Ok(files) = collect_relative_files(root) {
        for (relative, path) in files {
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if file_name == "skill-mcp-studio-cli" {
                check_size(
                    &path,
                    CLI_SIZE_LIMIT,
                    &format!("{label} 内置 CLI {relative}"),
                    errors,
                );
            } else if file_name == "skill-mcp-studio" {
                check_size(
                    &path,
                    APP_SIZE_LIMIT,
                    &format!("{label} 主程序 {relative}"),
                    errors,
                );
            }
        }
    }
}

fn audit_linux_appimage_tree(root: &Path, label: &str, errors: &mut Vec<String>) {
    fn visit(
        root: &Path,
        current: &Path,
        label: &str,
        oversized: &mut bool,
        app_files: &mut Vec<(String, PathBuf)>,
        errors: &mut Vec<String>,
    ) -> Result<(), String> {
        let entries = fs::read_dir(current)
            .map_err(|error| format!("无法读取 {}：{error}", current.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("无法遍历 {}：{error}", current.display()))?;
        for entry in entries {
            let path = entry.path();
            let relative = util::normalize_relative(root, &path)?;
            let lower = relative.to_ascii_lowercase();
            let is_app_payload = lower == "usr/lib/skill-mcp-studio"
                || lower.starts_with("usr/lib/skill-mcp-studio/");
            if lower.starts_with("usr/lib/") && !is_app_payload {
                errors.push(format!("{label} AppImage 不应内嵌第三方系统库：{relative}"));
            }
            errors.extend(
                util::scan_bytes_for_forbidden(relative.as_bytes(), &relative)
                    .into_iter()
                    .map(|item| format!("{label}：{item}")),
            );
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| format!("无法读取 {} 元数据：{error}", path.display()))?;
            if metadata.file_type().is_symlink() {
                if let Ok(target) = fs::read_link(&path) {
                    errors.extend(
                        util::scan_bytes_for_forbidden(
                            target.to_string_lossy().as_bytes(),
                            &relative,
                        )
                        .into_iter()
                        .map(|item| format!("{label}：{item}")),
                    );
                }
                continue;
            }
            if metadata.is_dir() {
                visit(root, &path, label, oversized, app_files, errors)?;
                continue;
            }
            if !metadata.is_file() {
                continue;
            }
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if file_name == "skill-mcp-studio-cli" {
                if !check_size(
                    &path,
                    CLI_SIZE_LIMIT,
                    &format!("{label} 内置 CLI {relative}"),
                    errors,
                ) {
                    *oversized = true;
                }
            } else if file_name == "skill-mcp-studio"
                && !check_size(
                    &path,
                    APP_SIZE_LIMIT,
                    &format!("{label} 主程序 {relative}"),
                    errors,
                )
            {
                *oversized = true;
            }
            app_files.push((relative, path));
        }
        Ok(())
    }

    let mut oversized = false;
    let mut app_files = Vec::new();
    if let Err(error) = visit(root, root, label, &mut oversized, &mut app_files, errors) {
        errors.push(format!("{label}：{error}"));
        return;
    }
    if oversized {
        return;
    }
    for (relative, path) in app_files {
        match util::scan_file_for_forbidden(&path, &relative) {
            Ok(findings) => {
                errors.extend(findings.into_iter().map(|item| format!("{label}：{item}")))
            }
            Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
        }
    }
}

fn audit_artifact<R: Executor + ?Sized>(
    runner: &R,
    kind: ArtifactKind,
    path: &Path,
    label: &str,
    platform: &str,
    allow_unsigned: bool,
    errors: &mut Vec<String>,
) {
    match kind {
        ArtifactKind::MacApp => audit_macos_app(runner, path, label, allow_unsigned, errors),
        ArtifactKind::MacDmg => {
            if check_size(path, APP_SIZE_LIMIT, &format!("{label} DMG"), errors) {
                match util::scan_file_for_forbidden(path, label) {
                    Ok(findings) => errors.extend(findings),
                    Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
                }
            }
            if !allow_unsigned {
                let spec = CommandSpec::new("codesign")
                    .args(["--verify", "--verbose=4"])
                    .arg(path.to_string_lossy().into_owned());
                if let Err(error) = run_checked(runner, &spec, "codesign") {
                    errors.push(error);
                }
                if !macos_internal_mode() {
                    verify_mac_ticket(runner, path, errors);
                }
            }
            let mount = match util::TempDir::new("audit-dmg-mount") {
                Ok(mount) => mount,
                Err(error) => {
                    errors.push(error);
                    return;
                }
            };
            let attach = CommandSpec::new("hdiutil")
                .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
                .arg(mount.path().to_string_lossy().into_owned())
                .arg(path.to_string_lossy().into_owned());
            match run_checked(runner, &attach, "hdiutil") {
                Ok(_) => {
                    audit_extracted_macos(runner, mount.path(), label, allow_unsigned, errors);
                    let detach = CommandSpec::new("hdiutil")
                        .arg("detach")
                        .arg(mount.path().to_string_lossy().into_owned())
                        .arg("-force");
                    if let Err(error) = run_checked(runner, &detach, "hdiutil") {
                        errors.push(error);
                    }
                }
                Err(error) => errors.push(error),
            }
        }
        ArtifactKind::Zip => {
            if check_size(path, APP_SIZE_LIMIT, &format!("{label} ZIP"), errors) {
                match util::scan_file_for_forbidden(path, label) {
                    Ok(findings) => errors.extend(findings),
                    Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
                }
            }
            let dest = match util::TempDir::new("audit-zip") {
                Ok(dest) => dest,
                Err(error) => {
                    errors.push(error);
                    return;
                }
            };
            let (spec, tool) = match platform {
                "macos-arm64" => (
                    CommandSpec::new("ditto")
                        .args(["-x", "-k"])
                        .arg(path.to_string_lossy().into_owned())
                        .arg(dest.path().to_string_lossy().into_owned()),
                    "ditto",
                ),
                "windows-x64" => (
                    CommandSpec::new("7z")
                        .args(["x", "-y"])
                        .arg(path.to_string_lossy().into_owned())
                        .arg(format!("-o{}", dest.path().display())),
                    "7z",
                ),
                _ => (
                    CommandSpec::new("unzip")
                        .args(["-q"])
                        .arg(path.to_string_lossy().into_owned())
                        .args(["-d"])
                        .arg(dest.path().to_string_lossy().into_owned()),
                    "unzip",
                ),
            };
            if let Err(error) = run_checked(runner, &spec, tool) {
                errors.push(error);
                return;
            }
            if platform == "macos-arm64" {
                audit_extracted_macos(runner, dest.path(), label, allow_unsigned, errors);
            } else if platform == "windows-x64" {
                audit_extracted_windows(runner, dest.path(), None, label, allow_unsigned, errors);
            } else {
                audit_linux_tree(dest.path(), label, errors);
            }
        }
        ArtifactKind::WindowsInstaller => {
            if check_size(path, APP_SIZE_LIMIT, &format!("{label} 安装包"), errors) {
                match util::scan_file_for_forbidden(path, label) {
                    Ok(findings) => errors.extend(findings),
                    Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
                }
            }
            let dest = match util::TempDir::new("audit-windows") {
                Ok(dest) => dest,
                Err(error) => {
                    errors.push(error);
                    return;
                }
            };
            if let Err(error) = extract_windows_installer(runner, path, dest.path()) {
                errors.push(error);
                return;
            }
            audit_extracted_windows(
                runner,
                dest.path(),
                Some(path),
                label,
                allow_unsigned,
                errors,
            );
        }
        ArtifactKind::WindowsCli => {
            if check_size(path, CLI_SIZE_LIMIT, &format!("{label} CLI"), errors) {
                match util::scan_file_for_forbidden(path, label) {
                    Ok(findings) => errors.extend(findings),
                    Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
                }
            }
            if !allow_unsigned {
                verify_windows_signature(runner, path, false, errors);
            }
        }
        ArtifactKind::UnixCli => {
            if check_size(path, CLI_SIZE_LIMIT, &format!("{label} CLI"), errors) {
                match util::scan_file_for_forbidden(path, label) {
                    Ok(findings) => errors.extend(findings),
                    Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
                }
            }
            if platform == "macos-arm64" && !allow_unsigned {
                verify_mac_signature(runner, path, false, errors);
            }
        }
        ArtifactKind::LinuxDeb => {
            if check_size(path, APP_SIZE_LIMIT, &format!("{label} DEB"), errors) {
                match util::scan_file_for_forbidden(path, label) {
                    Ok(findings) => errors.extend(findings),
                    Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
                }
            }
            let info = CommandSpec::new("dpkg-deb")
                .args(["-I"])
                .arg(path.to_string_lossy().into_owned());
            match run_checked(runner, &info, "dpkg-deb") {
                Ok(output) => {
                    let text = output.combined_text();
                    if !text.contains("libwebkit2gtk-4.1-0") {
                        errors.push(format!(
                            "{label} control metadata 缺少外部依赖 libwebkit2gtk-4.1-0"
                        ));
                    }
                    errors.extend(util::scan_bytes_for_forbidden(
                        text.as_bytes(),
                        &format!("{label} control metadata"),
                    ));
                }
                Err(error) => errors.push(error),
            }
            let dest = match util::TempDir::new("audit-deb") {
                Ok(dest) => dest,
                Err(error) => {
                    errors.push(error);
                    return;
                }
            };
            let extract = CommandSpec::new("dpkg-deb")
                .args(["-x"])
                .arg(path.to_string_lossy().into_owned())
                .arg(dest.path().to_string_lossy().into_owned());
            if let Err(error) = run_checked(runner, &extract, "dpkg-deb") {
                errors.push(error);
                return;
            }
            audit_linux_tree(dest.path(), label, errors);
        }
        ArtifactKind::LinuxRpm => {
            if check_size(path, APP_SIZE_LIMIT, &format!("{label} RPM"), errors) {
                match util::scan_file_for_forbidden(path, label) {
                    Ok(findings) => errors.extend(findings),
                    Err(error) => errors.push(format!("{label} 扫描失败：{error}")),
                }
            }
            let rpm2cpio = CommandSpec::new("rpm2cpio").arg(path.to_string_lossy().into_owned());
            let output = match runner.run(&rpm2cpio) {
                Ok(output) => output,
                Err(error) => {
                    errors.push(format!(
                        "缺少或无法执行审计/构建工具 rpm2cpio（{}）：{error}",
                        rpm2cpio.display()
                    ));
                    return;
                }
            };
            let payload = if output.success {
                output.stdout
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let stderr = stderr.trim();
                let has_cpio_magic =
                    output.stdout.starts_with(b"070701") || output.stdout.starts_with(b"070702");
                let has_cpio_trailer = output
                    .stdout
                    .windows(b"TRAILER!!!".len())
                    .any(|window| window == b"TRAILER!!!");
                if output.status == Some(1)
                    && stderr.is_empty()
                    && has_cpio_magic
                    && has_cpio_trailer
                {
                    // rpm 4.17's rpm2cpio exits 1 when RPMTAG_LONGARCHIVESIZE is
                    // absent even though it wrote the complete cpio stream; rpm-rs
                    // packages omit that legacy tag. cpio extraction below still
                    // validates the payload.
                    output.stdout
                } else {
                    errors.push(format!(
                        "rpm2cpio 执行失败（退出码 {:?}）：{}",
                        output.status,
                        if stderr.is_empty() {
                            "stderr 为空"
                        } else {
                            stderr
                        }
                    ));
                    return;
                }
            };
            let dest = match util::TempDir::new("audit-rpm") {
                Ok(dest) => dest,
                Err(error) => {
                    errors.push(error);
                    return;
                }
            };
            let cpio = CommandSpec::new("cpio")
                .args(["-idm", "--quiet"])
                .cwd(dest.path())
                .stdin(payload);
            if let Err(error) = run_checked(runner, &cpio, "cpio") {
                errors.push(error);
                return;
            }
            audit_linux_tree(dest.path(), label, errors);
        }
        ArtifactKind::LinuxAppImage => {
            if !check_size(path, APP_SIZE_LIMIT, &format!("{label} AppImage"), errors) {
                return;
            }
            let dest = match util::TempDir::new("audit-appimage") {
                Ok(dest) => dest,
                Err(error) => {
                    errors.push(error);
                    return;
                }
            };
            let spec = CommandSpec::new(path.to_string_lossy().into_owned())
                .arg("--appimage-extract")
                .cwd(dest.path());
            if let Err(error) = run_checked(runner, &spec, "AppImage") {
                errors.push(error);
                return;
            }
            let app_root = dest.path().join("squashfs-root");
            if !app_root.is_dir() {
                errors.push(format!("{label} AppImage 解包后缺少 squashfs-root"));
            }
            audit_linux_appimage_tree(&app_root, label, errors);
        }
    }
}

fn find_checksum_file(dir: &Path, platform: &str) -> Option<PathBuf> {
    let suffixes = util::checksum_suffixes(platform).ok()?;
    for suffix in suffixes {
        let path = dir.join(format!("SHA256SUMS.{suffix}"));
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn validate_checksums(
    dir: &Path,
    platform: &str,
    artifacts: &BTreeSet<String>,
    errors: &mut Vec<String>,
) {
    let Some(checksum_path) = find_checksum_file(dir, platform) else {
        errors.push(format!(
            "缺少 SHA256SUMS.<platform> 校验和文件（允许后缀：{:?}）",
            util::checksum_suffixes(platform).unwrap_or(&[])
        ));
        return;
    };
    let text = match fs::read_to_string(&checksum_path) {
        Ok(text) => text,
        Err(error) => {
            errors.push(format!("无法读取 {}：{error}", checksum_path.display()));
            return;
        }
    };
    let mut listed = BTreeSet::new();
    for (line_index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((hash, rest)) = line.split_once(char::is_whitespace) else {
            errors.push(format!(
                "{}:{} 校验和行格式非法",
                checksum_path.display(),
                line_index + 1
            ));
            continue;
        };
        let filename = rest.trim().trim_start_matches('*');
        if !util::is_hex64(hash) || !util::safe_relative(filename) {
            errors.push(format!(
                "{}:{} 校验和行哈希或文件名非法",
                checksum_path.display(),
                line_index + 1
            ));
            continue;
        }
        let file = dir.join(filename);
        if !file.is_file() {
            errors.push(format!("校验和引用了不存在的文件：{filename}"));
            continue;
        }
        listed.insert(filename.to_string());
        match util::sha256_file(&file) {
            Ok(actual) if actual.eq_ignore_ascii_case(hash) => {}
            Ok(actual) => errors.push(format!(
                "SHA-256 校验和不一致：{filename}（清单 {hash}，实际 {actual}）"
            )),
            Err(error) => errors.push(error),
        }
    }
    if listed.is_empty() {
        errors.push("SHA256SUMS 校验和文件不能为空".to_string());
    }
    for artifact in artifacts {
        if !listed.contains(artifact) {
            errors.push(format!("SHA256SUMS 未覆盖发布文件：{artifact}"));
        }
    }
}

pub fn audit_dir<R: Executor + ?Sized>(
    path: &Path,
    options: &AuditOptions,
    runner: &R,
) -> AuditReport {
    let mut errors = Vec::new();
    if !path.is_dir() {
        return AuditReport {
            platform: options.platform.clone().unwrap_or_default(),
            release_eligible: false,
            unsigned_internal: options.allow_unsigned_internal,
            artifacts: Vec::new(),
            errors: vec![format!("发布目录不存在：{}", path.display())],
        };
    }

    let mut entries: Vec<(String, PathBuf, Option<ArtifactKind>)> = Vec::new();
    match fs::read_dir(path) {
        Ok(read_dir) => {
            for entry in read_dir.flatten() {
                let entry_path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("SHA256SUMS.") {
                    continue;
                }
                let is_dir = entry_path.is_dir();
                let kind = classify_entry(&name, is_dir);
                entries.push((name, entry_path, kind));
            }
        }
        Err(error) => {
            errors.push(format!("无法读取发布目录 {}：{error}", path.display()));
        }
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));

    let platform = match &options.platform {
        Some(platform) => match util::canonical_platform(platform) {
            Ok(canonical) => canonical.to_string(),
            Err(error) => {
                errors.push(error);
                platform.clone()
            }
        },
        None => match infer_platform(&entries) {
            Ok(platform) => platform,
            Err(error) => {
                errors.push(error);
                String::new()
            }
        },
    };

    let mut artifacts = Vec::new();
    let mut artifact_names = BTreeSet::new();
    if entries.is_empty() {
        errors.push("发布目录为空，未发现发布产物".to_string());
    }
    for (name, entry_path, kind) in &entries {
        artifacts.push(name.clone());
        if entry_path.is_file() {
            artifact_names.insert(name.clone());
        }
        let Some(kind) = kind else {
            errors.push(format!("无法识别的发布产物：{name}"));
            continue;
        };
        if !platform.is_empty() && !kind_allowed_for_platform(*kind, &platform) {
            errors.push(format!("产物 {name} 与平台 {platform} 不匹配"));
            continue;
        }
        audit_artifact(
            runner,
            *kind,
            entry_path,
            name,
            &platform,
            options.allow_unsigned_internal,
            &mut errors,
        );
    }

    if !platform.is_empty() {
        validate_checksums(path, &platform, &artifact_names, &mut errors);
    }
    let release_eligible =
        errors.is_empty() && !options.allow_unsigned_internal && !self_signed_internal_mode();
    AuditReport {
        platform,
        release_eligible,
        unsigned_internal: options.allow_unsigned_internal,
        artifacts,
        errors,
    }
}

impl AuditReport {
    pub fn render_text(&self) -> String {
        let mut output = String::new();
        output.push_str(&format!("平台: {}\n", self.platform));
        output.push_str(&format!(
            "release_eligible: {}\nunsigned_internal: {}\n",
            self.release_eligible, self.unsigned_internal
        ));
        output.push_str(&format!("产物数量: {}\n", self.artifacts.len()));
        for artifact in &self.artifacts {
            output.push_str(&format!("  - {artifact}\n"));
        }
        if self.errors.is_empty() {
            output.push_str("✓ 发布产物审计通过\n");
        } else {
            output.push_str(&format!("✗ 审计发现 {} 项问题：\n", self.errors.len()));
            for error in &self.errors {
                output.push_str(&format!("  - {error}\n"));
            }
        }
        output
    }
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let Some(mut options) = parse_args(args)? else {
        println!("{}", usage());
        return Ok(());
    };
    if !options.path.is_absolute() {
        let candidate = root.join(&options.path);
        if candidate.exists() {
            options.path = candidate;
        }
    }
    let report = audit_dir(&options.path, &options, &SystemExecutor);
    print!("{}", report.render_text());
    if report.errors.is_empty() {
        if options.allow_unsigned_internal {
            println!("内部 unsigned 候选：release_eligible=false，禁止公开");
        } else if self_signed_internal_mode() {
            println!("内部自签名候选：release_eligible=false，禁止公开");
        }
        Ok(())
    } else {
        Err(format!(
            "audit-artifacts 失败（{} 项）",
            report.errors.len()
        ))
    }
}
