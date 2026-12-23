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
        "Add internal macOS distribution notice",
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
fn windows_signing_and_smoke_paths_are_preserved() {
    let build = workflow("build-windows.yml");
    for required in [
        "signtool sign",
        "signtool verify /pa /v",
        "Smoke test built-in and standalone CLI with isolated profile",
        "Upload verified Windows artifacts",
    ] {
        assert!(
            build.contains(required),
            "build-windows.yml missing {required:?}"
        );
    }

    let smoke = workflow("smoke-windows.yml");
    for required in [
        "Trust Windows signing certificate",
        "Run Windows install and smoke tests",
        "Upload smoke evidence",
    ] {
        assert!(
            smoke.contains(required),
            "smoke-windows.yml missing {required:?}"
        );
    }
}
