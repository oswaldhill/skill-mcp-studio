mod support;

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use support::{snapshot_tree, write_file, TempDir};
use xtask::command::{CommandOutput, CommandSpec};
use xtask::release_zip::{self, ReleaseZipOptions};
use xtask::util;

type CapturedCommands = Rc<RefCell<Vec<CommandSpec>>>;

fn seed_app(temp: &TempDir, name: &str) -> PathBuf {
    let app = temp.path().join(name);
    write_file(
        temp.path(),
        &format!("{name}/Contents/MacOS/skill-mcp-studio"),
        b"synthetic-main-binary",
    );
    write_file(
        temp.path(),
        &format!("{name}/Contents/Resources/binaries/skill-mcp-studio-cli"),
        b"synthetic-cli-binary",
    );
    write_file(
        temp.path(),
        &format!("{name}/Contents/Info.plist"),
        b"synthetic-plist",
    );
    for locale in ["zh.json", "en.json"] {
        write_file(
            temp.path(),
            &format!("{name}/Contents/Resources/locale/{locale}"),
            b"{}",
        );
    }
    app
}

fn fake_runner(
    signed: bool,
    stapled: bool,
    missing_codesign: bool,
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
                    Err("No such file or directory (os error 2)".to_string())
                } else if !signed {
                    Ok(CommandOutput::failure(1, "code object is not signed"))
                } else {
                    Ok(CommandOutput::success_with_stdout("signature-ok"))
                }
            }
            "xcrun" => {
                if spec.args.first().map(String::as_str) == Some("stapler") && !stapled {
                    Ok(CommandOutput::failure(
                        65,
                        "The staple and validate action failed",
                    ))
                } else {
                    Ok(CommandOutput::success_with_stdout("ticket-ok"))
                }
            }
            "spctl" => Ok(CommandOutput::success_with_stdout("accepted")),
            "ditto" => match spec.args.as_slice() {
                [flag, compression, keep_parent, source, output]
                    if flag == "-c" && compression == "-k" && keep_parent == "--keepParent" =>
                {
                    fs::write(output, source.as_bytes()).expect("write fake zip");
                    Ok(CommandOutput::success())
                }
                [extract, compression, archive, destination]
                    if extract == "-x" && compression == "-k" =>
                {
                    let source = fs::read_to_string(archive).expect("read fake zip");
                    let source_path = PathBuf::from(source);
                    fs::create_dir_all(destination).expect("create extraction root");
                    let name = source_path
                        .file_name()
                        .expect("app file name")
                        .to_os_string();
                    util::copy_dir_all(&source_path, &Path::new(destination).join(name))?;
                    Ok(CommandOutput::success())
                }
                _ => Ok(CommandOutput::failure(2, "unexpected ditto args")),
            },
            other => Ok(CommandOutput::failure(
                127,
                format!("unexpected program {other}"),
            )),
        }
    };
    (captured, runner)
}

#[test]
fn ditto_keep_parent_preserves_app_and_output_has_app_zip_suffix() {
    let temp = TempDir::new("release-zip-ok");
    let app = seed_app(&temp, "skill-mcp-studio.app");
    let output = temp.path().join("dist/skill-mcp-studio.app.zip");
    let before_tree = snapshot_tree(&app);
    let before_hash = util::sha256_tree(&app).expect("hash app");
    let (captured, runner) = fake_runner(true, true, false);

    let produced = release_zip::run_with(
        &ReleaseZipOptions {
            app: app.clone(),
            output: output.clone(),
        },
        &runner,
    )
    .expect("release zip");
    assert_eq!(produced, output);
    assert!(output.is_file());
    assert!(output
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".app.zip")));
    assert_eq!(snapshot_tree(&app), before_tree);
    assert_eq!(util::sha256_tree(&app).expect("hash after"), before_hash);

    let commands = captured.borrow();
    let ditto_create = commands
        .iter()
        .find(|spec| spec.program == "ditto" && spec.args.first().map(String::as_str) == Some("-c"))
        .expect("ditto create command");
    assert_eq!(
        ditto_create.args,
        vec![
            "-c".to_string(),
            "-k".to_string(),
            "--keepParent".to_string(),
            app.to_string_lossy().into_owned(),
            output.to_string_lossy().into_owned(),
        ]
    );
    assert!(
        commands
            .iter()
            .any(|spec| spec.program == "ditto"
                && spec.args.first().map(String::as_str) == Some("-x"))
    );
    assert!(commands.iter().any(|spec| spec.program == "codesign"));
    assert!(commands
        .iter()
        .any(|spec| spec.program == "xcrun" && spec.args.contains(&"validate".to_string())));
    assert!(commands.iter().any(|spec| spec.program == "spctl"));
    for spec in commands.iter() {
        assert!(
            !matches!(
                spec.program.as_str(),
                "sh" | "bash" | "zsh" | "cmd" | "powershell" | "pwsh"
            ),
            "must not use shell: {}",
            spec.display()
        );
    }
}

#[test]
fn unsigned_or_unstapled_app_is_rejected_before_packaging() {
    for (signed, stapled) in [(false, true), (true, false)] {
        let temp = TempDir::new("release-zip-unsigned");
        let app = seed_app(&temp, "skill-mcp-studio.app");
        let output = temp.path().join("dist/skill-mcp-studio.app.zip");
        let before = snapshot_tree(&app);
        let (captured, runner) = fake_runner(signed, stapled, false);
        let error = release_zip::run_with(
            &ReleaseZipOptions {
                app: app.clone(),
                output: output.clone(),
            },
            &runner,
        )
        .expect_err("must reject unsigned or unstapled app");
        assert!(!error.is_empty());
        assert!(!output.exists());
        assert_eq!(snapshot_tree(&app), before);
        assert!(!captured.borrow().iter().any(|spec| spec.program == "ditto"));
    }
}

#[test]
fn missing_locale_resource_blocks_release_zip() {
    let temp = TempDir::new("release-zip-locale");
    let app = seed_app(&temp, "skill-mcp-studio.app");
    fs::remove_file(app.join("Contents/Resources/locale/zh.json")).expect("remove zh locale");
    let output = temp.path().join("dist/skill-mcp-studio.app.zip");
    let (captured, runner) = fake_runner(true, true, false);
    let error = release_zip::run_with(
        &ReleaseZipOptions {
            app,
            output: output.clone(),
        },
        &runner,
    )
    .expect_err("missing locale must block release zip");
    assert!(error.contains("locale/zh.json"), "{error}");
    assert!(!output.exists());
    assert!(!captured.borrow().iter().any(|spec| spec.program == "ditto"));
}

#[test]
fn missing_codesign_tool_fails_instead_of_skipping() {
    let temp = TempDir::new("release-zip-missing-tool");
    let app = seed_app(&temp, "skill-mcp-studio.app");
    let output = temp.path().join("dist/skill-mcp-studio.app.zip");
    let (captured, runner) = fake_runner(true, true, true);
    let error = release_zip::run_with(
        &ReleaseZipOptions {
            app,
            output: output.clone(),
        },
        &runner,
    )
    .expect_err("missing tool must fail");
    assert!(error.contains("codesign"), "unexpected error: {error}");
    assert!(!output.exists());
    assert!(
        !captured
            .borrow()
            .iter()
            .any(|spec| spec.program == "ditto"
                && spec.args.first().map(String::as_str) == Some("-c"))
    );
}

#[test]
fn arguments_are_strict_and_help_is_available() {
    assert!(release_zip::parse_args(&["--help".to_string()]).expect("help"));
    assert!(!release_zip::parse_args(&[]).expect("no args"));
    assert!(release_zip::parse_args(&["--wat".to_string()]).is_err());
    assert!(release_zip::parse_args(&["extra".to_string()]).is_err());
}
