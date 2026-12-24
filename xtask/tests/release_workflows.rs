mod support;

use std::fs;

use support::workspace_root;

fn workflow(name: &str) -> String {
    let root = workspace_root();
    fs::read_to_string(root.join(".github/workflows").join(name))
        .unwrap_or_else(|error| panic!("read {name}: {error}"))
}

#[test]
fn macos_build_has_explicit_self_signed_internal_path() {
    let text = workflow("build-macos.yml");
    for required in [
        "self_signed=true",
        "notarize=false",
        "SMS_MACOS_INTERNAL=1",
        "sed 's/^subject=//'",
        "sed 's/^issuer=//'",
        "Ensure Cargo is on PATH",
        "security verify-cert -c \"$CERT_PEM\" -r \"$CERT_PEM\" -p codeSign",
        "security add-trusted-cert",
        "security verify-cert",
        "security find-identity",
        "codesign --verify --deep --strict --verbose=4 \"$APP\"",
        "Authority=$APPLE_SIGNING_IDENTITY",
        "Signature=adhoc",
        "if: steps.signing_mode.outputs.notarize == 'true'",
        "mode: notarized ? \"public\" : \"internal\"",
        "distribution: notarized ? \"public\" : \"internal\"",
        "signing: notarized ? \"developer-id\" : \"self-signed\"",
        "release_eligible: notarized",
        "notarized,",
    ] {
        assert!(
            text.contains(required),
            "build-macos.yml missing {required:?}"
        );
    }
}

#[test]
fn draft_release_accepts_internal_macos_without_publishing() {
    let text = workflow("release.yml");
    for required in [
        "Import and trust self-signed macOS certificate",
        "sudo -n true",
        "sudo security add-trusted-cert",
        "security verify-cert -c \"$CERT_PEM\" -r \"$CERT_PEM\" -p codeSign",
        "security verify-cert",
        "security find-identity",
        "security list-keychains -d user > \"$RUNNER_TEMP/keychains-before.txt\"",
        "security default-keychain -d user > \"$RUNNER_TEMP/default-keychain-before.txt\"",
        "security list-keychains -d user -s \"${keychains[@]}\"",
        "security default-keychain -d user -s \"$default_keychain\"",
        ".mode == \"internal\" and .distribution == \"internal\" and .signing == \"self-signed\"",
        ".release_eligible == false and .notarized == false",
        "Internal self-signed macOS artifact: not notarized and not publicly distributable",
        "Add internal distribution notices",
        "--draft",
        "--draft=true",
        "test \"$IS_DRAFT\" = \"true\"",
    ] {
        assert!(text.contains(required), "release.yml missing {required:?}");
    }
    assert!(
        !text.contains("--draft=false"),
        "release workflow must never publish a draft"
    );
}

#[test]
fn windows_internal_signing_never_installs_root_and_binds_smoke_commit() {
    let build = workflow("build-windows.yml");
    for required in [
        "signtool sign",
        "Require internal self-signed Authenticode signing credentials",
        "SubjectName.RawData",
        "WINDOWS_SIGNER_THUMBPRINT",
        "./scripts/verify-windows-signature.ps1",
        "mode = \"internal\"",
        "distribution = \"internal\"",
        "signing = \"self-signed\"",
        "release_eligible = $false",
        "signed = $true",
        "notarized = $false",
        "signer_thumbprint = $env:WINDOWS_SIGNER_THUMBPRINT",
        "SMS_WINDOWS_INTERNAL",
        "Smoke test built-in and standalone CLI with isolated profile",
        "Upload verified Windows artifacts",
    ] {
        assert!(
            build.contains(required),
            "build-windows.yml missing {required:?}"
        );
    }

    let release = workflow("release.yml");
    for required in [
        "Verify Windows artifact and signatures",
        "./scripts/verify-windows-signature.ps1",
        "$status.mode -ne \"internal\"",
        "$status.distribution -ne \"internal\"",
        "$status.signing -ne \"self-signed\"",
        "$status.release_eligible -ne $false",
        "$status.notarized -ne $false",
        "release-status signer_thumbprint does not match the build certificate",
        "SMS_WINDOWS_INTERNAL",
        "内部 Windows 构建说明",
        "受信任的根证书颁发机构",
        "self-signed",
    ] {
        assert!(
            release.contains(required),
            "release.yml missing {required:?}"
        );
    }

    let smoke = workflow("smoke-windows.yml");
    for required in [
        "expected_commit",
        "Verify artifact source commit",
        "-ExpectedCommit $env:EXPECTED_COMMIT",
        "-ExpectedThumbprint $expectedThumbprint",
        "Run Windows install and smoke tests",
        "Upload smoke evidence",
    ] {
        assert!(
            smoke.contains(required),
            "smoke-windows.yml missing {required:?}"
        );
    }

    for (name, text) in [
        ("build-windows.yml", &build),
        ("release.yml", &release),
        ("smoke-windows.yml", &smoke),
    ] {
        assert!(
            !text.contains("X509Store"),
            "{name} must not import the signing certificate into a trust store"
        );
        assert!(
            !text.contains("store.Add($cert)"),
            "{name} must not trust the supplied Windows signing certificate"
        );
        assert!(
            !text.contains("Trust Windows signing certificate"),
            "{name} must not install or trust the supplied certificate"
        );
        assert!(
            !text.contains("signtool verify /pa /v"),
            "{name} must not require the self-signed root to pass the OS trust chain"
        );
    }

    let smoke_script = fs::read_to_string(workspace_root().join("scripts/smoke-windows.ps1"))
        .expect("read scripts/smoke-windows.ps1");
    for required in [
        "[string]$ExpectedCommit",
        "[string]$ExpectedThumbprint",
        "($status.commit -eq $ExpectedCommit)",
        "($status.mode -eq \"internal\")",
        "($status.distribution -eq \"internal\")",
        "($status.signing -eq \"self-signed\")",
        "($status.release_eligible -eq $false)",
        "($status.notarized -eq $false)",
        "Assert-WindowsArtifactSignature $file",
        "verify-windows-signature.ps1",
        "commit = $ExpectedCommit",
    ] {
        assert!(
            smoke_script.contains(required),
            "scripts/smoke-windows.ps1 missing {required:?}"
        );
    }
    assert!(
        !smoke_script.contains("Get-Signtool"),
        "smoke script must not fall back to signtool default-trust verification"
    );
    assert!(
        !smoke_script.contains("Get-AuthenticodeSignature"),
        "smoke script must validate internal signatures through the shared helper"
    );

    let signature_script =
        fs::read_to_string(workspace_root().join("scripts/verify-windows-signature.ps1"))
            .expect("read scripts/verify-windows-signature.ps1");
    for required in [
        "$allowedStatuses = @(\"Valid\", \"UnknownError\", \"NotTrusted\")",
        "$subjectBytes -eq $issuerBytes",
        "Authenticode signer thumbprint mismatch",
        "$ExpectedThumbprint",
    ] {
        assert!(
            signature_script.contains(required),
            "scripts/verify-windows-signature.ps1 missing {required:?}"
        );
    }
}
