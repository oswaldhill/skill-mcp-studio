mod support;

use std::fs;
use std::path::Path;

use support::{write_file, TempDir};
use xtask::{no_python, privacy};

fn seed_clean_tree(root: &Path) {
    for relative in [
        "crates/sms-demo/src/lib.rs",
        "src-tauri/src/lib.rs",
        "xtask/src/lib.rs",
        "scripts/check.sh",
        "tools/helper.txt",
        ".github/workflows/test.yml",
    ] {
        write_file(root, relative, "clean\n");
    }
    write_file(root, "README.md", "No Python runtime.\n");
    write_file(root, "docs/guide.md", "Active guide.\n");
}

#[test]
fn scans_required_directories_and_active_docs() {
    let temp = TempDir::new("no-python-scope");
    seed_clean_tree(temp.path());
    write_file(
        temp.path(),
        "crates/sms-demo/src/lib.rs",
        "python3 -m demo\n",
    );
    write_file(
        temp.path(),
        "src-tauri/src/lib.rs",
        "Command::new(\"python\")\n",
    );
    write_file(temp.path(), "scripts/check.sh", "python3 scan.py\n");
    write_file(temp.path(), "tools/helper.txt", "PyInstaller bundle\n");
    write_file(
        temp.path(),
        ".github/workflows/test.yml",
        "run: python3 build.py\n",
    );
    write_file(temp.path(), "docs/guide.md", "Run python3 scan.py\n");

    let findings = no_python::scan(temp.path()).expect("scan");
    let paths: Vec<&str> = findings
        .iter()
        .map(|finding| finding.path.as_str())
        .collect();
    for expected in [
        "crates/sms-demo/src/lib.rs",
        "src-tauri/src/lib.rs",
        "scripts/check.sh",
        "tools/helper.txt",
        ".github/workflows/test.yml",
        "docs/guide.md",
    ] {
        assert!(paths.contains(&expected), "missing finding for {expected}");
    }
    assert!(no_python::run(temp.path()).is_err());
}

#[test]
fn whitelists_superpowers_and_detector_self_files() {
    let temp = TempDir::new("no-python-whitelist");
    seed_clean_tree(temp.path());
    write_file(
        temp.path(),
        "docs/superpowers/plans/old.md",
        "python3 scan.py\n",
    );
    write_file(
        temp.path(),
        "xtask/src/no_python.rs",
        "const RULE: &str = \"python3 scan.py\";\n",
    );
    write_file(
        temp.path(),
        "xtask/tests/no_python.rs",
        "const TEST: &str = \"PyInstaller scan.py\";\n",
    );

    let findings = no_python::scan(temp.path()).expect("scan");
    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
    no_python::run(temp.path()).expect("clean tree");
}

#[test]
fn only_balanced_history_markers_suppress_findings() {
    let temp = TempDir::new("no-python-history");
    seed_clean_tree(temp.path());
    let history_file = "docs/release/v1.0-rust-cutover.md";
    write_file(
        temp.path(),
        history_file,
        "before\n<!-- no-python:allow-history:start -->\npython3 scan.py\n<!-- no-python:allow-history:end -->\nafter\n",
    );
    let findings = no_python::scan(temp.path()).expect("scan");
    assert!(findings.is_empty(), "unexpected findings: {findings:?}");

    let cases = [
        (
            "README.md",
            "<!-- no-python:allow-history:start -->\npython3 scan.py\n",
            "unclosed",
        ),
        (
            "README.md",
            "<!-- no-python:allow-history:start -->\n<!-- no-python:allow-history:start -->\npython3 scan.py\n<!-- no-python:allow-history:end -->\n",
            "nested",
        ),
        (
            "README.md",
            "python3 scan.py\n<!-- no-python:allow-history:end -->\n",
            "without start",
        ),
    ];
    for (index, (path, content, expected)) in cases.iter().enumerate() {
        let temp = TempDir::new(&format!("no-python-marker-{index}"));
        seed_clean_tree(temp.path());
        write_file(temp.path(), path, content);
        let findings = no_python::scan(temp.path()).expect("scan");
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.to_lowercase().contains(expected)),
            "expected {expected} error, got {findings:?}"
        );
    }
}

#[test]
fn capitalized_python_prose_and_identifiers_do_not_trigger() {
    let temp = TempDir::new("no-python-prose");
    seed_clean_tree(temp.path());
    write_file(
        temp.path(),
        "README.md",
        "No Python runtime; pythonic helpers are unrelated.\n",
    );
    let findings = no_python::scan(temp.path()).expect("scan");
    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
}

#[test]
fn privacy_sha256_matches_standard_vectors() {
    assert_eq!(
        privacy::sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        privacy::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn privacy_scan_blocks_required_classes_without_echoing_values() {
    let email = concat!("alice", "@", "company.local");
    let disallowed_home = format!("/Users/{}", "privateuser");
    let windows_home = format!("C:\\Users\\{}", "privateuser");
    let private_key = concat!("-----BEGIN ", "RSA PRIVATE KEY-----");
    let credential = format!("ghp_{}", "x".repeat(24));
    let jwt = format!("eyJ{0}.eyJ{0}.{0}", "a".repeat(20));
    let text = format!(
        "{email}\n{disallowed_home}/repo\n{windows_home}/repo\n{private_key}\n{credential}\n{jwt}\n"
    );
    let findings = privacy::scan_text(&text, "memory.txt", &privacy::PrivacyPolicy::default());
    let kinds: Vec<&str> = findings.iter().map(|finding| finding.kind).collect();
    for required in [
        "private-key",
        "credential-token",
        "personal-email",
        "private-home-path",
    ] {
        assert!(kinds.contains(&required), "missing {required} in {kinds:?}");
    }
    for finding in &findings {
        assert!(!finding.message.contains(&credential));
        assert!(!finding.message.contains(email));
    }
    let jwt_only = format!("eyJ{0}.eyJ{0}.{0}", "a".repeat(20));
    let jwt_findings = privacy::scan_text(&jwt_only, "jwt.txt", &privacy::PrivacyPolicy::default());
    assert!(jwt_findings
        .iter()
        .any(|finding| finding.kind == "credential-token"));
    assert!(privacy::scan_text(
        "contact alice@example.com at /Users/alice/repo",
        "allowed.txt",
        &privacy::PrivacyPolicy::default(),
    )
    .is_empty());
}

#[test]
fn privacy_scan_uses_hashes_for_domains_identifiers_and_tilde_homes() {
    let mut policy = privacy::PrivacyPolicy::default();
    let domain = "private.invalid";
    let identifier = "syntheticaccount";
    let user = "syntheticuser";
    policy
        .blocked_domain_hashes
        .insert(privacy::sha256_hex(domain.as_bytes()));
    policy
        .blocked_identifier_hashes
        .insert(privacy::sha256_hex(identifier.as_bytes()));
    policy
        .blocked_home_user_hashes
        .insert(privacy::sha256_hex(user.as_bytes()));

    let domain_line = format!("visit sub.{domain}");
    let tilde_line = format!("~/{user}/notes");
    let text = format!("{domain_line}\n{identifier}\n{tilde_line}\n");
    let findings = privacy::scan_text(&text, "memory.txt", &policy);
    let kinds: Vec<&str> = findings.iter().map(|finding| finding.kind).collect();
    assert!(kinds.contains(&"private-domain"), "{kinds:?}");
    assert!(kinds.contains(&"private-identifier"), "{kinds:?}");
    assert!(kinds.contains(&"private-home-path"), "{kinds:?}");
}

#[test]
fn privacy_repository_scan_skips_binary_and_lock_files() {
    let temp = TempDir::new("privacy-repo");
    let email = concat!("alice", "@", "company.local");
    write_file(temp.path(), "crates/demo/src/lib.rs", format!("{email}\n"));
    write_file(temp.path(), "Cargo.lock", format!("{email}\n"));
    write_file(temp.path(), "crates/demo/src/blob.bin", [0u8, 1, 2, 3]);

    let findings =
        privacy::scan_repository(temp.path(), &privacy::PrivacyPolicy::default()).expect("scan");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].path, "crates/demo/src/lib.rs");
    assert!(privacy::run(temp.path()).is_err());

    fs::remove_file(temp.path().join("crates/demo/src/lib.rs")).expect("remove violation");
    privacy::run(temp.path()).expect("clean repository");
}
