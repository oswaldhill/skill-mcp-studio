mod support;

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use support::{write_file, TempDir};
use xtask::artifacts::{self, AuditOptions};
use xtask::command::{CommandOutput, CommandSpec};
use xtask::release_dmg::{self, ReleaseDmgOptions};
use xtask::util;

type CapturedCommands = Rc<RefCell<Vec<CommandSpec>>>;

struct InternalMode;

impl InternalMode {
    fn enter() -> Self {
        std::env::set_var("SMS_MACOS_INTERNAL", "1");
        Self
    }
}

impl Drop for InternalMode {
    fn drop(&mut self) {
        std::env::remove_var("SMS_MACOS_INTERNAL");
    }
}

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

fn fake_runner(
    app_source: PathBuf,
) -> (
    CapturedCommands,
    impl Fn(&CommandSpec) -> Result<CommandOutput, String>,
) {
    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    let runner = move |spec: &CommandSpec| {
        sink.borrow_mut().push(spec.clone());
        match spec.program.as_str() {
            "codesign" => Ok(CommandOutput::success_with_stdout("signature-ok")),
            "ditto" => {
                if let [source, destination] = spec.args.as_slice() {
                    util::copy_dir_all(Path::new(source), Path::new(destination))?;
                } else if spec.args.first().map(String::as_str) == Some("-x") {
                    let destination = spec.args.last().expect("ditto destination");
                    util::copy_dir_all(
                        &app_source,
                        &Path::new(destination).join("skill-mcp-studio.app"),
                    )?;
                } else {
                    return Ok(CommandOutput::failure(2, "unexpected ditto args"));
                }
                Ok(CommandOutput::success())
            }
            "hdiutil" => match spec.args.first().map(String::as_str) {
                Some("create") => {
                    let output = spec.args.last().expect("hdiutil output");
                    fs::write(output, b"synthetic-dmg").expect("write dmg");
                    Ok(CommandOutput::success())
                }
                Some("attach") => {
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
                    Ok(CommandOutput::success())
                }
                Some("detach") => Ok(CommandOutput::success()),
                _ => Ok(CommandOutput::failure(2, "unexpected hdiutil args")),
            },
            "xcrun" | "spctl" => Ok(CommandOutput::failure(
                1,
                "notarization and Gatekeeper must be skipped in internal mode",
            )),
            other => Ok(CommandOutput::failure(
                127,
                format!("unexpected tool {other}"),
            )),
        }
    };
    (captured, runner)
}

#[test]
fn self_signed_internal_mode_skips_notarization_and_is_not_release_eligible() {
    let _internal = InternalMode::enter();

    let dmg_temp = TempDir::new("internal-dmg");
    let app = dmg_temp.path().join("skill-mcp-studio.app");
    let embedded = app.join("Contents/Resources/binaries/skill-mcp-studio-cli");
    let standalone = dmg_temp
        .path()
        .join("dist/skill-mcp-studio-aarch64-apple-darwin");
    write_app(dmg_temp.path(), "skill-mcp-studio.app");
    write_file(
        dmg_temp.path(),
        "dist/skill-mcp-studio-aarch64-apple-darwin",
        b"synthetic-standalone-cli",
    );
    let options = ReleaseDmgOptions {
        app: app.clone(),
        embedded_cli: embedded,
        standalone_cli: standalone,
        output: dmg_temp
            .path()
            .join("dist/skill-mcp-studio_1.0.0_arm64.dmg"),
        signing_identity: "Synthetic Self-Signed".to_string(),
        notary_profile: String::new(),
    };
    let (captured, runner) = fake_runner(app);
    let output = release_dmg::run_with(&options, &runner).expect("internal dmg");
    assert!(output.is_file());
    let commands = captured.borrow();
    assert!(
        !commands
            .iter()
            .any(|spec| matches!(spec.program.as_str(), "xcrun" | "spctl")),
        "internal mode must not call notarization or Gatekeeper"
    );
    let sign = commands
        .iter()
        .find(|spec| {
            spec.program == "codesign"
                && spec.args.iter().any(|arg| arg == "--force")
                && spec.args.contains(&options.signing_identity)
        })
        .expect("DMG signing command");
    assert!(!sign.args.iter().any(|arg| arg == "--timestamp"));

    let audit_temp = TempDir::new("internal-audit");
    let dist = audit_temp.path().join("dist");
    let app_source = audit_temp.path().join("fixture-app");
    write_app(audit_temp.path(), "fixture-app");
    write_app(&dist, "skill-mcp-studio.app");
    write_file(&dist, "skill-mcp-studio.app.zip", b"synthetic-zip");
    write_file(&dist, "skill-mcp-studio_1.0.0_arm64.dmg", b"synthetic-dmg");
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
            "skill-mcp-studio_1.0.0_arm64.dmg",
            "skill-mcp-studio-aarch64-apple-darwin",
        ],
    );
    let (audit_captured, audit_runner) = fake_runner(app_source);
    let report = artifacts::audit_dir(
        &dist,
        &AuditOptions {
            path: dist.clone(),
            platform: Some("macos-arm64".to_string()),
            allow_unsigned_internal: false,
        },
        &audit_runner,
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(!report.release_eligible);
    assert!(!report.unsigned_internal);
    assert!(
        !audit_captured
            .borrow()
            .iter()
            .any(|spec| matches!(spec.program.as_str(), "xcrun" | "spctl")),
        "internal artifact audit must skip notarization and Gatekeeper"
    );
}
