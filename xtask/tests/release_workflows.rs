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
        "Add internal distribution notice",
        "内部 macOS 构建说明",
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
fn windows_internal_self_signed_release_never_mutates_the_trust_store() {
    let build = workflow("build-windows.yml");
    for required in [
        "signtool sign",
        "scripts/verify-windows-authenticode.ps1",
        "SMS_WINDOWS_INTERNAL=1",
        "SMS_WINDOWS_SIGNER_THUMBPRINT=$($cert.Thumbprint)",
        "mode = \"internal\"",
        "distribution = \"internal\"",
        "signing = \"self-signed\"",
        "release_eligible = $false",
        "signing_thumbprint = $env:SMS_WINDOWS_SIGNER_THUMBPRINT",
        "Smoke test built-in and standalone CLI with isolated profile",
        "Upload verified Windows artifacts",
    ] {
        assert!(
            build.contains(required),
            "build-windows.yml missing {required:?}"
        );
    }
    for forbidden in ["X509Store", "store.Add($cert)", "signtool verify /pa /v"] {
        assert!(
            !build.contains(forbidden),
            "build-windows.yml must not use {forbidden:?} in internal mode"
        );
    }

    let release = workflow("release.yml");
    for required in [
        "Load Windows signing certificate identity",
        "scripts/verify-windows-authenticode.ps1",
        "SMS_WINDOWS_INTERNAL: \"1\"",
        ".mode == \"internal\" and",
        ".distribution == \"internal\" and .signing == \"self-signed\" and",
        ".release_eligible == false and",
        "(.signing_thumbprint | test(\"^[0-9A-Fa-f]{40}$\"))",
        "Add internal distribution notice",
        "内部 Windows 构建说明",
        "release_eligible=false",
        "使用前需信任对应根证书",
    ] {
        assert!(
            release.contains(required),
            "release.yml missing {required:?}"
        );
    }
    for forbidden in [
        "Trust Windows signing certificate",
        "X509Store",
        "store.Add($cert)",
        "signtool verify /pa /v",
        "Windows 与 Linux 产物保持各自既有公开签名/构建口径",
    ] {
        assert!(
            !release.contains(forbidden),
            "release.yml must not contain {forbidden:?}"
        );
    }

    let smoke = workflow("smoke-windows.yml");
    for required in [
        "expected_commit",
        "Verify artifact source commit",
        "-ExpectedCommit $env:EXPECTED_COMMIT",
        "Run Windows install and smoke tests",
        "Upload smoke evidence",
    ] {
        assert!(
            smoke.contains(required),
            "smoke-windows.yml missing {required:?}"
        );
    }
    for forbidden in ["WINDOWS_CERTIFICATE", "X509Store", "store.Add($cert)"] {
        assert!(
            !smoke.contains(forbidden),
            "smoke-windows.yml must not contain {forbidden:?}"
        );
    }

    let helper =
        fs::read_to_string(workspace_root().join("scripts/verify-windows-authenticode.ps1"))
            .expect("read scripts/verify-windows-authenticode.ps1");
    for required in [
        "Get-AuthenticodeSignature",
        "$signature.SignerCertificate.Thumbprint -ne $ExpectedThumbprint",
        "$signature.SignerCertificate.Subject -ne $signature.SignerCertificate.Issuer",
        "@(\"Valid\", \"UnknownError\", \"NotTrusted\")",
        "internal Authenticode signature integrity failed",
    ] {
        assert!(
            helper.contains(required),
            "verify-windows-authenticode.ps1 missing {required:?}"
        );
    }
    assert!(
        !helper.contains("X509Store") && !helper.contains("signtool verify"),
        "internal Authenticode helper must not mutate trust or require a trusted root"
    );

    let smoke_script = fs::read_to_string(workspace_root().join("scripts/smoke-windows.ps1"))
        .expect("read scripts/smoke-windows.ps1");
    for required in [
        "[string]$ExpectedCommit",
        "($status.commit -eq $ExpectedCommit)",
        "$status.mode -eq \"internal\"",
        "$status.release_eligible -eq $false",
        "$status.signing_thumbprint -match '^[0-9A-Fa-f]{40}$'",
        "verify-windows-authenticode.ps1",
        "commit = $ExpectedCommit",
    ] {
        assert!(
            smoke_script.contains(required),
            "scripts/smoke-windows.ps1 missing {required:?}"
        );
    }
}
