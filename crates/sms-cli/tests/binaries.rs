#[test]
fn only_two_explicit_cli_binaries_are_defined() {
    let manifest = include_str!("../Cargo.toml");
    assert!(manifest.contains("autobins = false"));
    assert!(manifest.contains("name = \"skill-mcp-studio-cli\""));
    assert!(manifest.contains("name = \"scan\""));
    assert_eq!(manifest.matches("[[bin]]").count(), 2);
    assert!(!manifest.contains("name = \"skill-mcp-studio\"\n"));
}

#[test]
fn both_binaries_discover_help_without_side_effects() {
    for binary in [
        env!("CARGO_BIN_EXE_skill-mcp-studio-cli"),
        env!("CARGO_BIN_EXE_scan"),
    ] {
        let output = std::process::Command::new(binary)
            .arg("--help")
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("--management"));
        assert!(text.contains("--skill-cleanup-preview"));
    }
}
