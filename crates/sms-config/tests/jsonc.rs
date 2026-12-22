use sms_config::codec_jsonc::{
    mask_jsonc_comments, member_ranges, remove_object_members, validate_jsonc,
};

const SETTINGS: &str = include_str!("../../../fixtures/parity/config/settings.jsonc");

#[test]
fn removes_only_target_member_and_keeps_slashes_and_multibyte_names() {
    let updated = remove_object_members(SETTINGS, &["mcpServers"], &["old"]).unwrap();
    assert!(updated.contains("// leading comment"));
    assert!(
        updated.contains("\"url\": \"https://example.invalid/a//b\" // string contains slashes")
    );
    assert!(updated.contains("\"keep\""));
    assert!(!updated.contains("\"old\""));
    assert!(!updated.contains("多字节字符测试"));
    let masked = mask_jsonc_comments(&updated);
    let parsed: serde_json::Value = serde_json::from_str(&masked).unwrap();
    assert!(parsed["mcpServers"].get("old").is_none());
}

#[test]
fn validation_rejects_trailing_commas_and_broken_comments() {
    assert!(validate_jsonc(SETTINGS).is_ok());
    assert!(validate_jsonc("{\"a\": 1,}").is_err());
    assert!(validate_jsonc("{\"a\": 1 /* unterminated}").is_err());
}

#[test]
fn member_ranges_support_nested_paths_and_multiple_removals() {
    let raw = "{\n  \"a\": {\"x\": 1, \"y\": 2, \"z\": 3}\n}\n";
    let ranges = member_ranges(raw, &["a"], &["x", "z"]).unwrap();
    assert_eq!(ranges.len(), 2);
    let updated = remove_object_members(raw, &["a"], &["x", "z"]).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&updated).unwrap();
    assert_eq!(parsed["a"]["y"], 2);
    assert!(parsed["a"].get("x").is_none());
    assert!(parsed["a"].get("z").is_none());
    assert!(validate_jsonc(&updated).is_ok());
}

#[test]
fn missing_paths_are_noops() {
    let raw = "{\"a\": 1}\n";
    assert_eq!(
        remove_object_members(raw, &["missing"], &["x"]).unwrap(),
        raw
    );
}
