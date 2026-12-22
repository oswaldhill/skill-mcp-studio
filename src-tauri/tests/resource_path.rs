use std::fs;

use skill_mcp_studio_lib::compat::{resolve_resource_cli_for, resource_cli_candidates_for};

#[test]
fn windows_resource_dir_never_adds_an_extra_resources_segment() {
    let temp = tempfile::tempdir().unwrap();
    let resource_dir = temp.path().join("Skill MCP Studio");
    let binaries = resource_dir.join("binaries");
    fs::create_dir_all(&binaries).unwrap();
    let expected = binaries.join("skill-mcp-studio-cli.exe");
    fs::write(&expected, b"cli").unwrap();

    let candidates = resource_cli_candidates_for(&resource_dir, true);
    assert_eq!(candidates[0], expected);
    assert_eq!(candidates[1], resource_dir.join("skill-mcp-studio-cli.exe"));
    assert!(candidates
        .iter()
        .all(|candidate| !candidate.starts_with(resource_dir.join("resources"))));
    assert_eq!(
        resolve_resource_cli_for(&resource_dir, true),
        Some(expected)
    );
}

#[test]
fn unix_resource_dir_prefers_binaries_subdirectory_and_accepts_flat_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let resource_dir = temp.path().join("resources");
    fs::create_dir_all(resource_dir.join("binaries")).unwrap();
    let nested = resource_dir.join("binaries/skill-mcp-studio-cli");
    fs::write(&nested, b"cli").unwrap();
    assert_eq!(
        resolve_resource_cli_for(&resource_dir, false),
        Some(nested.clone())
    );

    fs::remove_file(&nested).unwrap();
    let flat = resource_dir.join("skill-mcp-studio-cli");
    fs::write(&flat, b"cli").unwrap();
    assert_eq!(resolve_resource_cli_for(&resource_dir, false), Some(flat));
}
