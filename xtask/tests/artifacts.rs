mod support;

use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::json;
use support::{snapshot_tree, write_file, TempDir};
use xtask::artifacts::{self, AuditOptions};
use xtask::command::{CommandOutput, CommandSpec};
use xtask::util;

type CapturedCommands = Rc<RefCell<Vec<CommandSpec>>>;

fn write_app(root: &Path, relative: &str) {
    write_file(
        root,
        &format!("{relative}/Contents/Info.plist"),
        b"synthetic-plist",
    );
    write_file(
        root,
        &format!("{relative}/Contents/MacOS/skill-mcp-studio"),
        b"synthetic-main",
    );
    write_file(
        root,
        &format!("{relative}/Contents/Resources/binaries/skill-mcp-studio-cli"),
        b"synthetic-cli",
    );
    for locale in ["zh.json", "en.json"] {
        write_file(
            root,
            &format!("{relative}/Contents/Resources/locale/{locale}"),
            b"{}",
        );
    }
}

fn write_checksums(dir: &Path, suffix: &str, files: &[&str]) {
    let mut text = String::new();
    for name in files {
        let hash = util::sha256_file(&dir.join(name)).expect("hash checksum input");
        text.push_str(&format!("{hash}  {name}\n"));
    }
    fs::write(dir.join(format!("SHA256SUMS.{suffix}")), text).expect("write checksums");
}

fn forbidden_packer_marker() -> Vec<u8> {
    ["pyinst", "aller"].concat().into_bytes()
}

fn forbidden_python_runtime() -> Vec<u8> {
    ["py", "thon3", ".11"].concat().into_bytes()
}

fn mac_fixture(temp: &TempDir) -> (PathBuf, PathBuf) {
    let dist = temp.path().join("dist");
    let app_source = temp.path().join("fixture-app");
    write_app(temp.path(), "fixture-app");
    write_app(&dist, "skill-mcp-studio.app");
    write_file(&dist, "skill-mcp-studio.app.zip", b"synthetic-zip");
    write_file(&dist, "skill-mcp-studio_0.60.0_arm64.dmg", b"synthetic-dmg");
    write_file(
        &dist,
        "skill-mcp-studio-aarch64-apple-darwin",
        b"synthetic-standalone-cli",
    );
    write_checksums(
        &dist,
        "macos-arm64",
        &[
            "skill-mcp-studio.app.zip",
            "skill-mcp-studio_0.60.0_arm64.dmg",
            "skill-mcp-studio-aarch64-apple-darwin",
        ],
    );
    (dist, app_source)
}

#[test]
fn mac_audit_requires_builtin_locale_resources() {
    let temp = TempDir::new("audit-mac-locale");
    let (dist, app_source) = mac_fixture(&temp);
    fs::remove_file(dist.join("skill-mcp-studio.app/Contents/Resources/locale/zh.json"))
        .expect("remove dist zh locale");
    fs::remove_file(app_source.join("Contents/Resources/locale/zh.json"))
        .expect("remove extracted zh locale");
    let (_, runner) = mac_runner(app_source, true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.contains("locale/zh.json")),
        "{:?}",
        report.errors
    );
}

fn mac_runner(
    app_source: PathBuf,
    signed: bool,
    missing_codesign: bool,
    archive_source: Option<PathBuf>,
) -> (
    CapturedCommands,
    impl Fn(&CommandSpec) -> Result<CommandOutput, String>,
) {
    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    let runner = move |spec: &CommandSpec| {
        sink.borrow_mut().push(spec.clone());
        match spec.program.as_str() {
            "codesign" => {
                if missing_codesign {
                    Err("No such file or directory".to_string())
                } else if !signed {
                    Ok(CommandOutput::failure(1, "not signed"))
                } else {
                    Ok(CommandOutput::success_with_stdout("signature-ok"))
                }
            }
            "xcrun" => Ok(CommandOutput::success_with_stdout("ticket-ok")),
            "spctl" => Ok(CommandOutput::success_with_stdout("accepted")),
            "ditto" => {
                let destination = spec.args.get(3).expect("ditto destination");
                let source = archive_source.as_ref().unwrap_or(&app_source);
                fs::create_dir_all(destination).expect("create extract dir");
                util::copy_dir_all(source, &Path::new(destination).join("skill-mcp-studio.app"))?;
                Ok(CommandOutput::success())
            }
            "hdiutil" => {
                if spec.args.first().map(String::as_str) == Some("attach") {
                    let index = spec
                        .args
                        .iter()
                        .position(|arg| arg == "-mountpoint")
                        .expect("mountpoint")
                        + 1;
                    let mount = &spec.args[index];
                    fs::create_dir_all(mount).expect("create mountpoint");
                    util::copy_dir_all(
                        &app_source,
                        &Path::new(mount).join("skill-mcp-studio.app"),
                    )?;
                }
                Ok(CommandOutput::success())
            }
            other => Ok(CommandOutput::failure(
                127,
                format!("unexpected tool {other}"),
            )),
        }
    };
    (captured, runner)
}

fn mac_options(dist: &Path, allow_unsigned: bool) -> AuditOptions {
    AuditOptions {
        path: dist.to_path_buf(),
        platform: Some("macos-arm64".to_string()),
        allow_unsigned_internal: allow_unsigned,
    }
}

#[test]
fn audits_signed_macos_app_zip_dmg_and_checksums() {
    let temp = TempDir::new("audit-macos-ok");
    let (dist, app_source) = mac_fixture(&temp);
    let (captured, runner) = mac_runner(app_source, true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.release_eligible);
    assert!(!report.unsigned_internal);
    assert!(report.artifacts.iter().any(|item| item.ends_with(".app")));
    assert!(report.artifacts.iter().any(|item| item.ends_with(".dmg")));
    assert!(report.artifacts.iter().any(|item| item.ends_with(".zip")));

    let commands = captured.borrow();
    for required in ["codesign", "xcrun", "spctl", "ditto", "hdiutil"] {
        assert!(
            commands.iter().any(|spec| spec.program == required),
            "missing verification tool call {required}"
        );
    }
}

#[test]
fn unsigned_internal_candidate_only_passes_with_flag_and_is_not_release_eligible() {
    let temp = TempDir::new("audit-internal");
    let (dist, app_source) = mac_fixture(&temp);
    let (_, failing_runner) = mac_runner(app_source.clone(), false, false, None);
    let strict = artifacts::audit_dir(&dist, &mac_options(&dist, false), &failing_runner);
    assert!(!strict.errors.is_empty());
    assert!(!strict.release_eligible);

    let (_, runner) = mac_runner(app_source, false, false, None);
    let internal = artifacts::audit_dir(&dist, &mac_options(&dist, true), &runner);
    assert!(internal.errors.is_empty(), "{:?}", internal.errors);
    assert!(internal.unsigned_internal);
    assert!(!internal.release_eligible);
}

#[cfg(unix)]
#[test]
fn macos_audit_does_not_follow_symlinks_outside_artifact() {
    let temp = TempDir::new("audit-symlink");
    let (dist, app_source) = mac_fixture(&temp);
    let external = temp.path().join("external-apps");
    fs::create_dir_all(external.join("Unrelated.app")).expect("create external app");
    std::os::unix::fs::symlink(&external, app_source.join("Applications"))
        .expect("create Applications symlink");
    let (_, runner) = mac_runner(app_source, true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.release_eligible);
}

#[test]
fn missing_signature_tool_fails_and_names_the_tool() {
    let temp = TempDir::new("audit-missing-tool");
    let (dist, app_source) = mac_fixture(&temp);
    let (_, runner) = mac_runner(app_source, true, true, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(!report.errors.is_empty());
    assert!(
        report.errors.iter().any(|item| item.contains("codesign")),
        "{:?}",
        report.errors
    );
    assert!(!report.release_eligible);
}

#[test]
fn rejects_forbidden_runtime_and_packer_markers_in_files_and_archives() {
    let temp = TempDir::new("audit-markers");
    let (dist, app_source) = mac_fixture(&temp);
    let marker = forbidden_packer_marker();
    let cli = dist.join("skill-mcp-studio-aarch64-apple-darwin");
    let mut bytes = fs::read(&cli).expect("read cli");
    bytes.extend_from_slice(&marker);
    fs::write(&cli, &bytes).expect("write marker");
    write_checksums(
        &dist,
        "macos-arm64",
        &[
            "skill-mcp-studio.app.zip",
            "skill-mcp-studio_0.60.0_arm64.dmg",
            "skill-mcp-studio-aarch64-apple-darwin",
        ],
    );
    let (_, runner) = mac_runner(app_source.clone(), true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(
        report.errors.iter().any(|item| item.contains("禁止")),
        "{:?}",
        report.errors
    );

    let temp = TempDir::new("audit-archive-marker");
    let (dist, archive_app_source) = mac_fixture(&temp);
    let bad_archive = temp.path().join("bad-archive-app");
    write_app(temp.path(), "bad-archive-app");
    write_file(
        temp.path(),
        "bad-archive-app/Contents/Resources/runtime.bin",
        forbidden_python_runtime(),
    );
    let (_, runner) = mac_runner(archive_app_source, true, false, Some(bad_archive));
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(
        report.errors.iter().any(|item| item.contains("禁止")),
        "{:?}",
        report.errors
    );
}

#[test]
fn rejects_legacy_script_and_runtime_markers() {
    for marker in [
        concat!("scan", ".py").as_bytes().to_vec(),
        concat!("\0py", "thon -m\0").as_bytes().to_vec(),
    ] {
        let temp = TempDir::new("audit-runtime-command");
        let (dist, app_source) = mac_fixture(&temp);
        let cli = dist.join("skill-mcp-studio-aarch64-apple-darwin");
        let mut bytes = fs::read(&cli).expect("read cli");
        bytes.extend_from_slice(&marker);
        fs::write(&cli, &bytes).expect("write marker");
        write_checksums(
            &dist,
            "macos-arm64",
            &[
                "skill-mcp-studio.app.zip",
                "skill-mcp-studio_0.60.0_arm64.dmg",
                "skill-mcp-studio-aarch64-apple-darwin",
            ],
        );
        let (_, runner) = mac_runner(app_source, true, false, None);
        let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
        assert!(
            report.errors.iter().any(|item| item.contains("禁止")),
            "{:?}",
            report.errors
        );
    }

    let temp = TempDir::new("audit-runtime-zip");
    let (dist, app_source) = mac_fixture(&temp);
    write_file(
        &dist,
        "skill-mcp-studio.app.zip",
        concat!("archive-scan", ".py").as_bytes(),
    );
    write_checksums(
        &dist,
        "macos-arm64",
        &[
            "skill-mcp-studio.app.zip",
            "skill-mcp-studio_0.60.0_arm64.dmg",
            "skill-mcp-studio-aarch64-apple-darwin",
        ],
    );
    let (_, runner) = mac_runner(app_source, true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(
        report.errors.iter().any(|item| item.contains("禁止")),
        "{:?}",
        report.errors
    );
}

#[test]
fn enforces_app_and_cli_size_budgets() {
    let temp = TempDir::new("audit-cli-size");
    let (dist, app_source) = mac_fixture(&temp);
    let cli = dist.join("skill-mcp-studio-aarch64-apple-darwin");
    let file = OpenOptions::new().write(true).open(&cli).expect("open cli");
    file.set_len(20 * 1024 * 1024 + 1).expect("sparse cli");
    write_checksums(
        &dist,
        "macos-arm64",
        &[
            "skill-mcp-studio.app.zip",
            "skill-mcp-studio_0.60.0_arm64.dmg",
            "skill-mcp-studio-aarch64-apple-darwin",
        ],
    );
    let (_, runner) = mac_runner(app_source.clone(), true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(
        report
            .errors
            .iter()
            .any(|item| item.contains("20") || item.contains("CLI")),
        "{:?}",
        report.errors
    );

    let temp = TempDir::new("audit-app-size");
    let (dist, app_source) = mac_fixture(&temp);
    let padding = dist.join("skill-mcp-studio.app/Contents/Resources/padding.bin");
    let file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&padding)
        .expect("create padding");
    file.set_len(80 * 1024 * 1024 + 1)
        .expect("sparse app padding");
    let (_, runner) = mac_runner(app_source, true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(
        report
            .errors
            .iter()
            .any(|item| item.contains("80") || item.contains("App")),
        "{:?}",
        report.errors
    );
}

#[test]
fn checksum_mismatch_missing_file_and_unlisted_file_fail() {
    let temp = TempDir::new("audit-checksum");
    let (dist, app_source) = mac_fixture(&temp);
    let cli = dist.join("skill-mcp-studio-aarch64-apple-darwin");
    fs::write(&cli, b"changed-after-checksum").expect("mutate cli");
    let (_, runner) = mac_runner(app_source.clone(), true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(
        report
            .errors
            .iter()
            .any(|item| item.contains("SHA-256") || item.contains("校验和")),
        "{:?}",
        report.errors
    );

    fs::remove_file(dist.join("SHA256SUMS.macos-arm64")).expect("remove checksum");
    let (_, runner) = mac_runner(app_source.clone(), true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(
        report.errors.iter().any(|item| item.contains("SHA256SUMS")),
        "{:?}",
        report.errors
    );

    let temp = TempDir::new("audit-unlisted");
    let (dist, app_source) = mac_fixture(&temp);
    write_checksums(
        &dist,
        "macos-arm64",
        &[
            "skill-mcp-studio.app.zip",
            "skill-mcp-studio_0.60.0_arm64.dmg",
        ],
    );
    let (_, runner) = mac_runner(app_source, true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(
        report
            .errors
            .iter()
            .any(|item| item.contains("校验和") || item.contains("未覆盖")),
        "{:?}",
        report.errors
    );
}

fn windows_fixture(temp: &TempDir, wrong_resource_layer: bool) -> PathBuf {
    let dist = temp.path().join("dist");
    write_file(
        &dist,
        "skill-mcp-studio_0.60.0_x64-setup.exe",
        b"synthetic-nsis",
    );
    write_file(
        &dist,
        "skill-mcp-studio_0.60.0_x64_en-US.msi",
        b"synthetic-msi",
    );
    write_file(&dist, "skill-mcp-studio-cli.exe", b"synthetic-cli");
    write_checksums(
        &dist,
        "windows-x64",
        &[
            "skill-mcp-studio_0.60.0_x64-setup.exe",
            "skill-mcp-studio_0.60.0_x64_en-US.msi",
            "skill-mcp-studio-cli.exe",
        ],
    );
    let _ = wrong_resource_layer;
    dist
}

fn windows_runner(
    wrong_resource_layer: bool,
    signed: bool,
) -> (
    CapturedCommands,
    impl Fn(&CommandSpec) -> Result<CommandOutput, String>,
) {
    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    let runner = move |spec: &CommandSpec| {
        sink.borrow_mut().push(spec.clone());
        match spec.program.as_str() {
            "signtool" => {
                if signed {
                    Ok(CommandOutput::success_with_stdout("signature-ok"))
                } else {
                    Ok(CommandOutput::failure(1, "not signed"))
                }
            }
            "msiexec" => {
                let target = spec
                    .args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("TARGETDIR="))
                    .expect("msiexec TARGETDIR");
                fs::create_dir_all(target).expect("create msiexec output");
                fs::write(
                    Path::new(target).join("skill-mcp-studio.exe"),
                    b"synthetic-main",
                )
                .expect("write main exe");
                let relative = if wrong_resource_layer {
                    "resources/binaries/skill-mcp-studio-cli.exe"
                } else {
                    "binaries/skill-mcp-studio-cli.exe"
                };
                let cli_path = Path::new(target).join(relative);
                fs::create_dir_all(cli_path.parent().expect("cli parent")).expect("create cli dir");
                fs::write(cli_path, b"synthetic-cli").expect("write cli");
                Ok(CommandOutput::success())
            }
            "7z" => {
                if spec
                    .args
                    .iter()
                    .any(|arg| arg.to_ascii_lowercase().ends_with(".msi"))
                {
                    return Err(
                        "MSI must be extracted with msiexec administrative install".to_string()
                    );
                }
                let output_dir = spec
                    .args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("-o"))
                    .expect("7z -o");
                fs::create_dir_all(output_dir).expect("create 7z output");
                fs::write(
                    Path::new(output_dir).join("skill-mcp-studio.exe"),
                    b"synthetic-main",
                )
                .expect("write main exe");
                let relative = if wrong_resource_layer {
                    "resources/binaries/skill-mcp-studio-cli.exe"
                } else {
                    "binaries/skill-mcp-studio-cli.exe"
                };
                let cli_path = Path::new(output_dir).join(relative);
                fs::create_dir_all(cli_path.parent().expect("cli parent")).expect("create cli dir");
                fs::write(cli_path, b"synthetic-cli").expect("write cli");
                Ok(CommandOutput::success())
            }
            other => Ok(CommandOutput::failure(
                127,
                format!("unexpected tool {other}"),
            )),
        }
    };
    (captured, runner)
}

#[test]
fn windows_audit_requires_exact_binaries_cli_path_without_extra_resources_layer() {
    let temp = TempDir::new("audit-windows-ok");
    let dist = windows_fixture(&temp, false);
    let (captured, runner) = windows_runner(false, true);
    let report = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("windows-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.release_eligible);
    let commands = captured.borrow();
    assert!(commands.iter().any(|spec| spec.program == "msiexec"));
    assert!(commands
        .iter()
        .filter(|spec| spec.program == "7z")
        .all(|spec| !spec
            .args
            .iter()
            .any(|arg| arg.to_ascii_lowercase().ends_with(".msi"))));

    let temp = TempDir::new("audit-windows-bad-path");
    let dist = windows_fixture(&temp, true);
    let (_, runner) = windows_runner(true, true);
    let report = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("windows-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    );
    assert!(
        report
            .errors
            .iter()
            .any(|item| item.contains("resources") || item.contains("binaries")),
        "{:?}",
        report.errors
    );
}

#[test]
fn windows_unsigned_requires_internal_flag_and_signtool() {
    let temp = TempDir::new("audit-windows-unsigned");
    let dist = windows_fixture(&temp, false);
    let (_, runner) = windows_runner(false, false);
    let strict = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("windows-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    );
    assert!(!strict.errors.is_empty());
    let internal = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("windows-x64".to_string()),
            allow_unsigned_internal: true,
        },
        &runner,
    );
    assert!(internal.errors.is_empty(), "{:?}", internal.errors);
    assert!(!internal.release_eligible);
}

fn linux_fixture(temp: &TempDir) -> PathBuf {
    let dist = temp.path().join("dist");
    write_file(&dist, "skill-mcp-studio_0.60.0_amd64.deb", b"synthetic-deb");
    write_file(
        &dist,
        "skill-mcp-studio-0.60.0-1.x86_64.rpm",
        b"synthetic-rpm",
    );
    write_file(
        &dist,
        "skill-mcp-studio_0.60.0_amd64.AppImage",
        b"synthetic-appimage",
    );
    write_file(
        &dist,
        "skill-mcp-studio-x86_64-unknown-linux-gnu",
        b"synthetic-cli",
    );
    write_checksums(
        &dist,
        "linux-x64",
        &[
            "skill-mcp-studio_0.60.0_amd64.deb",
            "skill-mcp-studio-0.60.0-1.x86_64.rpm",
            "skill-mcp-studio_0.60.0_amd64.AppImage",
            "skill-mcp-studio-x86_64-unknown-linux-gnu",
        ],
    );
    dist
}

#[test]
fn audits_linux_packages_with_required_unpack_tools_and_without_python() {
    let temp = TempDir::new("audit-linux");
    let dist = linux_fixture(&temp);
    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    let runner = move |spec: &CommandSpec| {
        sink.borrow_mut().push(spec.clone());
        let program = Path::new(&spec.program)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&spec.program);
        match program {
            "dpkg-deb" => {
                if spec.args.iter().any(|arg| arg == "-I") {
                    Ok(CommandOutput::success_with_stdout(
                        "Package: skill-mcp-studio\nDepends: libwebkit2gtk-4.1-0, libgtk-3-0\n",
                    ))
                } else {
                    let dest = spec.args.last().expect("deb extract dest");
                    fs::create_dir_all(dest).expect("deb dir");
                    fs::write(Path::new(dest).join("skill-mcp-studio"), b"synthetic-main")
                        .expect("deb main");
                    Ok(CommandOutput::success())
                }
            }
            "rpm2cpio" => Ok(CommandOutput::success_with_stdout(b"cpio-stream".to_vec())),
            "cpio" => {
                let cwd = spec.cwd.as_ref().expect("cpio cwd");
                fs::create_dir_all(cwd.join("binaries")).expect("rpm binaries");
                fs::write(cwd.join("binaries/skill-mcp-studio-cli"), b"synthetic-cli")
                    .expect("rpm cli");
                Ok(CommandOutput::success())
            }
            "skill-mcp-studio_0.60.0_amd64.AppImage" => {
                let cwd = spec.cwd.as_ref().expect("appimage cwd");
                fs::create_dir_all(cwd.join("squashfs-root")).expect("appimage root");
                fs::write(cwd.join("squashfs-root/AppRun"), b"synthetic-apprun")
                    .expect("appimage run");
                Ok(CommandOutput::success())
            }
            other => Ok(CommandOutput::failure(
                127,
                format!("unexpected tool {other}"),
            )),
        }
    };
    let report = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("linux-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.release_eligible);
    let commands = captured.borrow();
    assert!(commands.iter().any(|spec| spec.program == "dpkg-deb"));
    assert!(commands.iter().any(|spec| spec.program == "rpm2cpio"));
    assert!(commands.iter().any(|spec| spec.program == "cpio"));
}

#[test]
fn parse_args_is_strict_and_help_lists_usage() {
    assert!(artifacts::parse_args(&["--help".to_string()])
        .expect("help")
        .is_none());
    let options = artifacts::parse_args(&[
        "--path".to_string(),
        "dist".to_string(),
        "--platform".to_string(),
        "linux-x64".to_string(),
        "--allow-unsigned-internal".to_string(),
    ])
    .expect("valid options")
    .expect("not help");
    assert_eq!(options.platform.as_deref(), Some("linux-x64"));
    assert!(options.allow_unsigned_internal);
    assert!(artifacts::parse_args(&[]).is_err());
    assert!(artifacts::parse_args(&["--path".to_string()]).is_err());
    assert!(artifacts::parse_args(&[
        "--path".to_string(),
        "dist".to_string(),
        "--platform".to_string(),
        "plan9".to_string(),
    ])
    .is_err());
    assert!(artifacts::parse_args(&[
        "--path".to_string(),
        "dist".to_string(),
        "--wat".to_string(),
    ])
    .is_err());
    assert!(artifacts::parse_args(&[
        "--path".to_string(),
        "dist".to_string(),
        "--allow-unsigned-internal".to_string(),
        "--allow-unsigned-internal".to_string(),
    ])
    .is_err());
    assert!(artifacts::parse_args(&[
        "--path".to_string(),
        "dist".to_string(),
        "--path".to_string(),
        "other".to_string(),
    ])
    .is_err());
}

#[test]
fn report_snapshot_and_unknown_artifacts_are_safe_for_temp_only_tests() {
    let temp = TempDir::new("audit-immutable");
    let (dist, app_source) = mac_fixture(&temp);
    let before = snapshot_tree(&dist);
    let (_, runner) = mac_runner(app_source, true, false, None);
    let report = artifacts::audit_dir(&dist, &mac_options(&dist, false), &runner);
    assert!(report.errors.is_empty());
    assert_eq!(snapshot_tree(&dist), before);
    let json = json!({
        "platform": report.platform,
        "release_eligible": report.release_eligible,
        "artifacts": report.artifacts,
    });
    assert_eq!(json["platform"], "macos-arm64");
}

fn sparse_file(path: &Path, bytes: u64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create sparse parent");
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .expect("create sparse file");
    file.set_len(bytes).expect("set sparse length");
}

fn linux_appimage_dist(temp: &TempDir) -> PathBuf {
    let dist = temp.path().join("dist");
    write_file(&dist, "skill-mcp-studio_1.0.0_amd64.AppImage", b"appimage");
    write_file(&dist, "skill-mcp-studio-x86_64-unknown-linux-gnu", b"cli");
    write_checksums(
        &dist,
        "linux-x64",
        &[
            "skill-mcp-studio_1.0.0_amd64.AppImage",
            "skill-mcp-studio-x86_64-unknown-linux-gnu",
        ],
    );
    dist
}

#[test]
fn linux_appimage_rejects_bundled_system_libraries() {
    let temp = TempDir::new("audit-appimage-system-libs");
    let dist = linux_appimage_dist(&temp);
    let runner = |spec: &CommandSpec| {
        let program = Path::new(&spec.program)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&spec.program);
        if program != "skill-mcp-studio_1.0.0_amd64.AppImage" {
            return Ok(CommandOutput::failure(127, "unexpected tool"));
        }
        let cwd = spec.cwd.as_ref().expect("appimage cwd");
        let root = cwd.join("squashfs-root");
        write_file(&root, "AppRun", b"#!/bin/sh\n");
        write_file(&root, "usr/bin/skill-mcp-studio", b"main");
        write_file(
            &root,
            "usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli",
            b"cli",
        );
        sparse_file(
            &root.join("usr/lib/libwebkit2gtk-4.1.so.0"),
            90 * 1024 * 1024,
        );
        Ok(CommandOutput::success())
    };
    let report = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("linux-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    );
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.contains("不应内嵌第三方系统库")
                && error.contains("libwebkit2gtk-4.1.so.0")),
        "{:?}",
        report.errors
    );
    assert!(!report.release_eligible);
}

#[test]
fn linux_appimage_allows_app_payload_directory_under_usr_lib() {
    let temp = TempDir::new("audit-appimage-app-payload");
    let dist = linux_appimage_dist(&temp);
    let runner = |spec: &CommandSpec| {
        let program = Path::new(&spec.program)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&spec.program);
        if program != "skill-mcp-studio_1.0.0_amd64.AppImage" {
            return Ok(CommandOutput::failure(127, "unexpected tool"));
        }
        let cwd = spec.cwd.as_ref().expect("appimage cwd");
        let root = cwd.join("squashfs-root");
        write_file(&root, "AppRun", b"#!/bin/sh\n");
        write_file(&root, "usr/bin/skill-mcp-studio", b"main");
        write_file(
            &root,
            "usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli",
            b"cli",
        );
        Ok(CommandOutput::success())
    };
    let report = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("linux-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.release_eligible);
}

#[test]
fn linux_appimage_enforces_app_and_cli_size_budgets() {
    let temp = TempDir::new("audit-appimage-oversize");
    let dist = linux_appimage_dist(&temp);
    let oversized_cli = 21 * 1024 * 1024;
    let runner = move |spec: &CommandSpec| {
        let program = Path::new(&spec.program)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&spec.program);
        if program != "skill-mcp-studio_1.0.0_amd64.AppImage" {
            return Ok(CommandOutput::failure(127, "unexpected tool"));
        }
        let cwd = spec.cwd.as_ref().expect("appimage cwd");
        let root = cwd.join("squashfs-root");
        write_file(&root, "usr/bin/skill-mcp-studio", b"main");
        sparse_file(
            &root.join("usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli"),
            oversized_cli,
        );
        Ok(CommandOutput::success())
    };
    let report = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("linux-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    );
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.contains("内置 CLI") && error.contains("超过上限 20 MiB")),
        "{:?}",
        report.errors
    );

    let temp = TempDir::new("audit-appimage-main-oversize");
    let dist = linux_appimage_dist(&temp);
    let oversized_main = 81 * 1024 * 1024;
    let runner = move |spec: &CommandSpec| {
        let program = Path::new(&spec.program)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&spec.program);
        if program != "skill-mcp-studio_1.0.0_amd64.AppImage" {
            return Ok(CommandOutput::failure(127, "unexpected tool"));
        }
        let cwd = spec.cwd.as_ref().expect("appimage cwd");
        let root = cwd.join("squashfs-root");
        sparse_file(&root.join("usr/bin/skill-mcp-studio"), oversized_main);
        write_file(
            &root,
            "usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli",
            b"cli",
        );
        Ok(CommandOutput::success())
    };
    let report = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("linux-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    );
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.contains("主程序") && error.contains("超过上限 80 MiB")),
        "{:?}",
        report.errors
    );
}

#[test]
fn linux_appimage_rejects_legacy_runtime_files_and_payload_markers() {
    let temp = TempDir::new("audit-appimage-runtime-marker");
    let dist = linux_appimage_dist(&temp);
    let runner = |spec: &CommandSpec| {
        let program = Path::new(&spec.program)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&spec.program);
        if program != "skill-mcp-studio_1.0.0_amd64.AppImage" {
            return Ok(CommandOutput::failure(127, "unexpected tool"));
        }
        let cwd = spec.cwd.as_ref().expect("appimage cwd");
        let root = cwd.join("squashfs-root");
        write_file(&root, "usr/bin/skill-mcp-studio", b"main");
        write_file(
            &root,
            "usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli",
            forbidden_python_runtime(),
        );
        let runtime_name =
            String::from_utf8(forbidden_python_runtime()).expect("runtime marker text");
        let runtime_relative = ["usr/lib/lib", runtime_name.as_str(), ".so.1.0"].concat();
        write_file(&root, &runtime_relative, b"not-scanned-as-third-party");
        Ok(CommandOutput::success())
    };
    let report = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("linux-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    );
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.contains("运行时库标记")),
        "{:?}",
        report.errors
    );
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.contains("运行时版本标记")),
        "{:?}",
        report.errors
    );
}

fn audit_linux_rpm_with_rpm2cpio_output(
    status: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
) -> Vec<String> {
    let temp = TempDir::new("audit-rpm417");
    let dist = temp.path().join("dist");
    write_file(&dist, "skill-mcp-studio-1.0.0-1.x86_64.rpm", b"rpm");
    write_file(&dist, "skill-mcp-studio-x86_64-unknown-linux-gnu", b"cli");
    write_checksums(
        &dist,
        "linux-x64",
        &[
            "skill-mcp-studio-1.0.0-1.x86_64.rpm",
            "skill-mcp-studio-x86_64-unknown-linux-gnu",
        ],
    );
    let success = status == Some(0);
    let runner = move |spec: &CommandSpec| {
        let program = Path::new(&spec.program)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&spec.program);
        match program {
            "rpm2cpio" => Ok(CommandOutput {
                status,
                stdout: stdout.clone(),
                stderr: stderr.clone(),
                success,
            }),
            "cpio" => {
                let cwd = spec.cwd.as_ref().expect("cpio cwd");
                write_file(cwd, "usr/bin/skill-mcp-studio", b"main");
                write_file(
                    cwd,
                    "usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli",
                    b"cli",
                );
                Ok(CommandOutput::success())
            }
            _ => Ok(CommandOutput::failure(127, "unexpected tool")),
        }
    };
    artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("linux-x64".to_string()),
            allow_unsigned_internal: false,
        },
        &runner,
    )
    .errors
}

#[test]
fn linux_rpm_accepts_rpm417_exit_one_only_for_complete_cpio_stream() {
    let complete = b"070701...TRAILER!!!".to_vec();
    let errors = audit_linux_rpm_with_rpm2cpio_output(Some(1), complete.clone(), Vec::new());
    assert!(errors.is_empty(), "{errors:?}");

    let truncated = b"070701...".to_vec();
    let errors = audit_linux_rpm_with_rpm2cpio_output(Some(1), truncated, Vec::new());
    assert!(
        errors
            .iter()
            .any(|error| error.contains("rpm2cpio 执行失败")),
        "{errors:?}"
    );

    let errors = audit_linux_rpm_with_rpm2cpio_output(
        Some(1),
        complete,
        b"warning: digest mismatch".to_vec(),
    );
    assert!(
        errors.iter().any(|error| error.contains("digest mismatch")),
        "{errors:?}"
    );
}
