mod support;

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use support::{snapshot_tree, write_file, TempDir};
use xtask::command::{CommandOutput, CommandSpec};
use xtask::release_dmg::{self, ReleaseDmgOptions};
use xtask::util;

type CapturedCommands = Rc<RefCell<Vec<CommandSpec>>>;

fn seed_inputs(temp: &TempDir) -> (PathBuf, PathBuf, PathBuf) {
    let app = temp.path().join("skill-mcp-studio.app");
    let embedded = app.join("Contents/Resources/binaries/skill-mcp-studio-cli");
    let standalone = temp
        .path()
        .join("dist/skill-mcp-studio-aarch64-apple-darwin");
    write_file(
        temp.path(),
        "skill-mcp-studio.app/Contents/MacOS/skill-mcp-studio",
        b"synthetic-main-binary",
    );
    write_file(
        temp.path(),
        "skill-mcp-studio.app/Contents/Info.plist",
        b"synthetic-plist",
    );
    write_file(
        temp.path(),
        "skill-mcp-studio.app/Contents/Resources/binaries/skill-mcp-studio-cli",
        b"synthetic-embedded-cli",
    );
    for locale in ["zh.json", "en.json"] {
        write_file(
            temp.path(),
            &format!("skill-mcp-studio.app/Contents/Resources/locale/{locale}"),
            b"{}",
        );
    }
    write_file(
        temp.path(),
        "dist/skill-mcp-studio-aarch64-apple-darwin",
        b"synthetic-standalone-cli",
    );
    (app, embedded, standalone)
}

fn fake_runner(
    app_signed: bool,
) -> (
    CapturedCommands,
    impl Fn(&CommandSpec) -> Result<CommandOutput, String>,
) {
    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    let runner = move |spec: &CommandSpec| {
        sink.borrow_mut().push(spec.clone());
        match spec.program.as_str() {
            "ditto" => {
                let [source, destination] = spec.args.as_slice() else {
                    return Ok(CommandOutput::failure(2, "wrong ditto args"));
                };
                util::copy_dir_all(Path::new(source), Path::new(destination))?;
                Ok(CommandOutput::success())
            }
            "hdiutil" => {
                if spec.args.first().map(String::as_str) != Some("create") {
                    return Ok(CommandOutput::failure(2, "unexpected hdiutil args"));
                }
                let output = spec.args.last().expect("output path");
                fs::write(output, b"synthetic-dmg").expect("write dmg");
                Ok(CommandOutput::success())
            }
            "codesign" => {
                if spec
                    .args
                    .iter()
                    .any(|arg| arg.ends_with("skill-mcp-studio.app"))
                    && !app_signed
                {
                    Ok(CommandOutput::failure(1, "app is not signed"))
                } else {
                    Ok(CommandOutput::success_with_stdout("signature-ok"))
                }
            }
            "xcrun" => Ok(CommandOutput::success_with_stdout("notary-ok")),
            "spctl" => Ok(CommandOutput::success_with_stdout("accepted")),
            other => Ok(CommandOutput::failure(
                127,
                format!("unexpected program {other}"),
            )),
        }
    };
    (captured, runner)
}

fn options(temp: &TempDir) -> ReleaseDmgOptions {
    let (app, embedded_cli, standalone_cli) = seed_inputs(temp);
    ReleaseDmgOptions {
        app,
        embedded_cli,
        standalone_cli,
        output: temp.path().join("dist/skill-mcp-studio_0.60.0_arm64.dmg"),
        signing_identity: "Synthetic Developer ID Application".to_string(),
        notary_profile: "synthetic-notary-profile".to_string(),
    }
}

#[test]
fn dmg_flow_directly_consumes_signed_app_and_preserves_all_inputs() {
    let temp = TempDir::new("release-dmg-ok");
    let opts = options(&temp);
    let app_before_tree = snapshot_tree(&opts.app);
    let app_before_hash = util::sha256_tree(&opts.app).expect("app hash");
    let embedded_before = util::sha256_file(&opts.embedded_cli).expect("embedded hash");
    let standalone_before = util::sha256_file(&opts.standalone_cli).expect("standalone hash");
    let (captured, runner) = fake_runner(true);

    let output = release_dmg::run_with(&opts, &runner).expect("release dmg");
    assert_eq!(output, opts.output);
    assert!(output.is_file());
    assert_eq!(snapshot_tree(&opts.app), app_before_tree);
    assert_eq!(
        util::sha256_tree(&opts.app).expect("app hash after"),
        app_before_hash
    );
    assert_eq!(
        util::sha256_file(&opts.embedded_cli).expect("embedded hash after"),
        embedded_before
    );
    assert_eq!(
        util::sha256_file(&opts.standalone_cli).expect("standalone hash after"),
        standalone_before
    );

    let commands = captured.borrow();
    assert!(commands.iter().all(|spec| {
        spec.program != "tauri"
            && !spec
                .args
                .iter()
                .any(|arg| arg == "tauri" || arg == "bundle")
            && !matches!(
                spec.program.as_str(),
                "sh" | "bash" | "zsh" | "cmd" | "powershell" | "pwsh"
            )
    }));
    assert!(commands.iter().any(|spec| {
        spec.program == "hdiutil"
            && spec.args.first().map(String::as_str) == Some("create")
            && spec.args.iter().any(|arg| arg == "-srcfolder")
    }));
    assert!(commands.iter().any(|spec| {
        spec.program == "codesign"
            && spec.args.contains(&"--force".to_string())
            && spec.args.contains(&opts.signing_identity)
            && spec.args.last() == Some(&opts.output.to_string_lossy().into_owned())
    }));
    assert!(commands.iter().any(|spec| {
        spec.program == "xcrun"
            && spec.args.starts_with(&[
                "notarytool".to_string(),
                "submit".to_string(),
                opts.output.to_string_lossy().into_owned(),
                "--keychain-profile".to_string(),
                opts.notary_profile.clone(),
                "--wait".to_string(),
            ])
    }));
    assert!(commands.iter().any(|spec| {
        spec.program == "xcrun"
            && spec.args.starts_with(&[
                "stapler".to_string(),
                "staple".to_string(),
                opts.output.to_string_lossy().into_owned(),
            ])
    }));
    assert!(commands.iter().any(|spec| {
        spec.program == "xcrun"
            && spec.args.starts_with(&[
                "stapler".to_string(),
                "validate".to_string(),
                opts.output.to_string_lossy().into_owned(),
            ])
    }));
}

#[test]
fn unsigned_app_fails_before_any_packaging_command() {
    let temp = TempDir::new("release-dmg-unsigned");
    let opts = options(&temp);
    let before = snapshot_tree(&opts.app);
    let (captured, runner) = fake_runner(false);
    let error = release_dmg::run_with(&opts, &runner).expect_err("unsigned app must fail");
    assert!(
        error.contains("失败") || error.contains("签名"),
        "unexpected error: {error}"
    );
    assert!(!opts.output.exists());
    assert_eq!(snapshot_tree(&opts.app), before);
    assert!(!captured.borrow().iter().any(|spec| {
        spec.program == "hdiutil" && spec.args.first().map(String::as_str) == Some("create")
    }));
    assert!(!captured.borrow().iter().any(|spec| spec.program == "ditto"));
}

#[test]
fn empty_identity_or_notary_profile_is_rejected_before_commands() {
    for (identity, profile) in [("", "synthetic-profile"), ("Synthetic ID", "")] {
        let temp = TempDir::new("release-dmg-options");
        let mut opts = options(&temp);
        opts.signing_identity = identity.to_string();
        opts.notary_profile = profile.to_string();
        let (captured, runner) = fake_runner(true);
        assert!(release_dmg::run_with(&opts, &runner).is_err());
        assert!(captured.borrow().is_empty());
        assert!(!opts.output.exists());
    }
}

#[test]
fn arguments_are_strict_and_help_is_available() {
    assert!(release_dmg::parse_args(&["--help".to_string()]).expect("help"));
    assert!(!release_dmg::parse_args(&[]).expect("no args"));
    assert!(release_dmg::parse_args(&["--wat".to_string()]).is_err());
    assert!(release_dmg::parse_args(&["extra".to_string()]).is_err());

    let temp = TempDir::new("release-dmg-paths");
    let mut opts = options(&temp);
    opts.output = temp.path().join("dist/not-a-dmg.zip");
    let (captured, runner) = fake_runner(true);
    assert!(release_dmg::run_with(&opts, &runner).is_err());
    assert!(captured.borrow().is_empty());

    let mut opts = options(&temp);
    opts.embedded_cli = temp.path().join("standalone-cli-outside-app");
    write_file(temp.path(), "standalone-cli-outside-app", b"synthetic-cli");
    let (captured, runner) = fake_runner(true);
    assert!(release_dmg::run_with(&opts, &runner).is_err());
    assert!(captured.borrow().is_empty());
}
