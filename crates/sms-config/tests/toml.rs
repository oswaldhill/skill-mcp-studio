use sms_config::codec_toml::{
    parse_mcp_servers_toml, parse_reasonix_json, parse_reasonix_toml, validate_toml, TomlEditor,
};

const MCP_TOML: &str = include_str!("../../../fixtures/parity/config/mcp.toml");
const REASONIX_TOML: &str = include_str!("../../../fixtures/parity/config/reasonix.toml");
const REASONIX_JSON: &str = include_str!("../../../fixtures/parity/config/reasonix.json");

#[test]
fn parses_multiline_and_dotted_mcp_servers() {
    let servers = parse_mcp_servers_toml(MCP_TOML, "mcp_servers").unwrap();
    assert_eq!(servers["example"]["command"], "multi\nline\nvalue");
    assert_eq!(
        servers["dotted.name"]["url"],
        "https://example.invalid/dotted"
    );
    assert!(validate_toml(MCP_TOML).is_ok());
}

#[test]
fn toml_edit_preserves_comments_and_multiline_strings() {
    let mut editor = TomlEditor::new(Some(MCP_TOML)).unwrap();
    editor
        .set_string(
            &["mcp_servers", "example", "url"],
            "https://example.invalid/new",
        )
        .unwrap();
    let rendered = editor.render();
    assert!(rendered.contains("# toml comment preserved by toml_edit"));
    assert!(rendered.contains("\"\"\"multi\nline\nvalue\"\"\""));
    editor.remove(&["mcp_servers", "dotted.name", "url"]);
    let parsed = editor.parse().unwrap();
    assert!(parsed.get("mcp_servers").is_some());
}

#[test]
fn reasonix_toml_and_json_parse_to_expected_servers() {
    let toml = parse_reasonix_toml(REASONIX_TOML).unwrap();
    assert_eq!(toml["old"]["command"], "npx -y old-server");
    let json = parse_reasonix_json(REASONIX_JSON).unwrap();
    assert_eq!(json["old"]["args"][0], "-y");
    assert_eq!(json["keep"]["command"], "keep");
}

#[test]
fn invalid_toml_fails_with_config_error() {
    let error = validate_toml("[broken").unwrap_err();
    assert!(error.message.contains("TOML parse error"));
}
