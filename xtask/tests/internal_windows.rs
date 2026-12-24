mod support;

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;

use support::{write_file, TempDir};
use xtask::artifacts::{self, AuditOptions};
use xtask::command::{CommandOutput, CommandSpec};
use xtask::util;

struct InternalWindowsEnv {
    previous_mode: Option<String>,
    previous_thumbprint: Option<String>,
}

impl InternalWindowsEnv {
    fn enter() -> Self {
        let previous_mode = std::env::var("SMS_WINDOWS_INTERNAL").ok();
        let previous_thumbprint = std::env::var("WINDOWS_SIGNER_THUMBPRINT").ok();
        std::env::set_var("SMS_WINDOWS_INTERNAL", "1");
        std::env::set_var("WINDOWS_SIGNER_THUMBPRINT", "A".repeat(40));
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

#[test]
fn windows_internal_mode_verifies_self_signature_without_signtool_trust() {
    let _env = InternalWindowsEnv::enter();
    let temp = TempDir::new("audit-windows-internal");
    let dist = temp.path().join("dist");
    write_file(
        &dist,
        "skill-mcp-studio_1.0.2_x64-setup.exe",
        b"synthetic-nsis",
    );
    write_file(
        &dist,
        "skill-mcp-studio_1.0.2_x64_en-US.msi",
        b"synthetic-msi",
    );
    write_file(
        &dist,
        "skill-mcp-studio-x86_64-pc-windows-msvc.exe",
        b"synthetic-cli",
    );
    write_checksums(
        &dist,
        &[
            "skill-mcp-studio_1.0.2_x64-setup.exe",
            "skill-mcp-studio_1.0.2_x64_en-US.msi",
            "skill-mcp-studio-x86_64-pc-windows-msvc.exe",
        ],
    );

    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    let runner = move |spec: &CommandSpec| {
        sink.borrow_mut().push(spec.clone());
        match spec.program.as_str() {
            "powershell.exe" => Ok(CommandOutput::success_with_stdout("internal signature ok")),
            "signtool" => Ok(CommandOutput::failure(
                1,
                "signtool default trust must not run for internal self-signed artifacts",
            )),
            "7z" => {
                let output = spec
                    .args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("-o"))
                    .expect("7z output directory");
                write_file(Path::new(output), "skill-mcp-studio.exe", b"synthetic-main");
                write_file(
                    Path::new(output),
                    "binaries/skill-mcp-studio-cli.exe",
                    b"synthetic-cli",
                );
                Ok(CommandOutput::success())
            }
            "msiexec" => {
                let target = spec
                    .args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("TARGETDIR="))
                    .expect("msiexec output directory");
                write_file(Path::new(target), "skill-mcp-studio.exe", b"synthetic-main");
                write_file(
                    Path::new(target),
                    "binaries/skill-mcp-studio-cli.exe",
                    b"synthetic-cli",
                );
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
        !commands.iter().any(|spec| spec.program == "signtool"),
        "internal audit must not invoke signtool default-trust verification"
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
        assert!(spec.args.iter().any(|arg| arg == "-Mode"));
        assert!(spec.args.iter().any(|arg| arg == "internal"));
        assert!(spec.args.iter().any(|arg| arg == "-ExpectedThumbprint"));
        assert!(spec.args.iter().any(|arg| arg == &"A".repeat(40)));
    }
}
