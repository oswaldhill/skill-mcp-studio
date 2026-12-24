mod support;

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use support::{write_file, TempDir};
use xtask::artifacts::{self, AuditOptions};
use xtask::command::{CommandOutput, CommandSpec};
use xtask::util;

const THUMBPRINT: &str = "0123456789abcdef0123456789abcdef01234567";

type CapturedCommands = Rc<RefCell<Vec<CommandSpec>>>;
type FakeRunner = Box<dyn Fn(&CommandSpec) -> Result<CommandOutput, String>>;

struct InternalWindowsEnv {
    previous_mode: Option<String>,
    previous_thumbprint: Option<String>,
}

impl InternalWindowsEnv {
    fn enter() -> Self {
        let previous_mode = std::env::var("SMS_WINDOWS_INTERNAL").ok();
        let previous_thumbprint = std::env::var("WINDOWS_SIGNER_THUMBPRINT").ok();
        std::env::set_var("SMS_WINDOWS_INTERNAL", "1");
        std::env::set_var("WINDOWS_SIGNER_THUMBPRINT", THUMBPRINT);
        Self {
            previous_mode,
            previous_thumbprint,
        }
    }
}

impl Drop for InternalWindowsEnv {
    fn drop(&mut self) {
        match &self.previous_mode {
            Some(value) => std::env::set_var("SMS_WINDOWS_INTERNAL", value),
            None => std::env::remove_var("SMS_WINDOWS_INTERNAL"),
        }
        match &self.previous_thumbprint {
            Some(value) => std::env::set_var("WINDOWS_SIGNER_THUMBPRINT", value),
            None => std::env::remove_var("WINDOWS_SIGNER_THUMBPRINT"),
        }
    }
}

fn write_checksums(dir: &Path, files: &[&str]) {
    let mut text = String::new();
    for name in files {
        let hash = util::sha256_file(&dir.join(name)).expect("hash checksum input");
        text.push_str(&format!("{hash}  {name}\n"));
    }
    fs::write(dir.join("SHA256SUMS.windows-x64"), text).expect("write checksums");
}

fn windows_fixture(temp: &TempDir) -> PathBuf {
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
        &[
            "skill-mcp-studio_0.60.0_x64-setup.exe",
            "skill-mcp-studio_0.60.0_x64_en-US.msi",
            "skill-mcp-studio-cli.exe",
        ],
    );
    dist
}

fn fake_runner() -> (CapturedCommands, FakeRunner) {
    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    let runner: FakeRunner = Box::new(move |spec: &CommandSpec| {
        sink.borrow_mut().push(spec.clone());
        match spec.program.as_str() {
            "msiexec" => {
                let target = spec
                    .args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("TARGETDIR="))
                    .expect("msiexec TARGETDIR");
                fs::create_dir_all(target).expect("create msiexec output");
                write_file(Path::new(target), "skill-mcp-studio.exe", b"synthetic-main");
                write_file(
                    Path::new(target),
                    "binaries/skill-mcp-studio-cli.exe",
                    b"synthetic-cli",
                );
                Ok(CommandOutput::success())
            }
            "7z" => {
                let output_dir = spec
                    .args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("-o"))
                    .expect("7z -o");
                fs::create_dir_all(output_dir).expect("create 7z output");
                write_file(
                    Path::new(output_dir),
                    "skill-mcp-studio.exe",
                    b"synthetic-main",
                );
                write_file(
                    Path::new(output_dir),
                    "binaries/skill-mcp-studio-cli.exe",
                    b"synthetic-cli",
                );
                Ok(CommandOutput::success())
            }
            "powershell.exe" => Ok(CommandOutput::success_with_stdout("signature-ok")),
            other => Ok(CommandOutput::failure(
                127,
                format!("unexpected tool {other}"),
            )),
        }
    });
    (captured, runner)
}

#[test]
fn windows_internal_audit_uses_certificate_identity_without_trust_store_mutation() {
    let _internal = InternalWindowsEnv::enter();
    let temp = TempDir::new("audit-windows-internal");
    let dist = windows_fixture(&temp);
    let (captured, runner) = fake_runner();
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
    assert!(!report.release_eligible);
    assert!(!report.unsigned_internal);

    let commands = captured.borrow();
    assert!(
        commands.iter().all(|spec| spec.program != "signtool"),
        "internal Windows audit must not require an OS-trusted signtool verification"
    );
    let internal_checks: Vec<_> = commands
        .iter()
        .filter(|spec| spec.program == "powershell.exe")
        .collect();
    assert!(!internal_checks.is_empty());
    for spec in internal_checks {
        assert!(
            spec.env_remove.contains("PSModulePath"),
            "internal Windows audit must not leak PowerShell 7's module path into Windows PowerShell: {spec:?}"
        );
        assert!(
            spec.args.iter().any(|arg| arg == "-ArtifactPath"),
            "internal Windows audit must pass -ArtifactPath: {spec:?}"
        );
        assert!(
            spec.args.iter().any(|arg| {
                arg.ends_with("scripts/verify-windows-signature.ps1")
                    || arg.ends_with("scripts\\verify-windows-signature.ps1")
            }),
            "internal Windows audit must use the Windows signature helper: {spec:?}"
        );
        assert!(
            spec.args
                .windows(2)
                .any(|pair| pair[0] == "-ExpectedThumbprint" && pair[1] == THUMBPRINT),
            "internal Windows audit must pass the expected thumbprint: {spec:?}"
        );
        assert!(
            spec.args
                .windows(2)
                .any(|pair| pair[0] == "-Mode" && pair[1] == "internal"),
            "internal Windows audit must pass internal mode: {spec:?}"
        );
    }
    drop(commands);

    std::env::remove_var("WINDOWS_SIGNER_THUMBPRINT");
    let (_, runner) = fake_runner();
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
            .any(|error| error.contains("WINDOWS_SIGNER_THUMBPRINT")),
        "{:?}",
        report.errors
    );
}
