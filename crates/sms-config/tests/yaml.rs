use sms_config::yaml_doc::{
    emit_yaml_deterministic, parse_yaml_tolerant, validate_yaml, YamlSpanDocument,
};

const COMMENTS: &str = include_str!("../../../fixtures/parity/config/config_comments.yaml");
const CORDIS: &str = include_str!("../../../fixtures/parity/config/cordis_js.yml");

#[test]
fn preserves_comments_anchors_js() {
    let document = YamlSpanDocument::new(COMMENTS).unwrap();
    let updated = document
        .set_value(&["settings", "language"], &serde_json::json!("en"))
        .unwrap();
    assert!(updated.contains("# top-level comment kept in v1"));
    assert!(updated.contains("language: en  # trailing comment must survive"));
    assert!(updated.contains("custom_anchor: &base  # anchor comment"));
    assert!(updated.contains("custom_ref: *base"));
    assert!(updated.contains("unified_skills_dir: \"~/.skills-manager/skills\""));
    let parsed = parse_yaml_tolerant(&updated).unwrap();
    assert_eq!(parsed["settings"]["language"], "en");

    let parsed = parse_yaml_tolerant(CORDIS).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 2);
    let cordis = YamlSpanDocument::new(CORDIS).unwrap();
    let item = cordis.find_sequence_item("id", "mcp-remote").unwrap();
    let replacement = "- id: mcp-remote\n  config:\n    serverName: example-remote\n    url: https://example.invalid/changed\n  disabled: !!js process.env.DISABLE === '1'";
    let updated = cordis.replace_sequence_item(&item, replacement);
    assert!(updated.contains("disabled: !!js process.env.DISABLE === '1'"));
    assert!(updated.contains("# cordis patch with custom tag"));
    assert!(updated.contains("id: keep-entry"));
    let parsed = parse_yaml_tolerant(&updated).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 2);
}

#[test]
fn set_missing_nested_value_appends_deterministically() {
    let document = YamlSpanDocument::new("settings:\n  language: zh\n").unwrap();
    let updated = document
        .set_value(&["settings", "patrol_enabled"], &serde_json::json!(true))
        .unwrap();
    assert!(updated.contains("patrol_enabled: true"));
    let parsed = parse_yaml_tolerant(&updated).unwrap();
    assert_eq!(parsed["settings"]["patrol_enabled"], true);
}

#[test]
fn block_sequence_append_and_remove_preserve_neighbours() {
    let raw = "- id: keep\n  note: unchanged\n- id: drop\n  note: remove\n";
    let document = YamlSpanDocument::new(raw).unwrap();
    let appended = document
        .append_sequence_value(&["unused"], "x")
        .unwrap_or_default();
    assert!(appended.is_empty() || parse_yaml_tolerant(&appended).is_err());

    let sequence = YamlSpanDocument::new(raw).unwrap();
    let drop_item = sequence.find_sequence_item("id", "drop").unwrap();
    let without = sequence.remove_sequence_item(&drop_item);
    assert!(without.contains("id: keep"));
    assert!(!without.contains("id: drop"));
    validate_yaml(&without).unwrap();
}

#[test]
fn crlf_is_preserved_when_editing_existing_lines() {
    let raw = "settings:\r\n  language: zh  # keep\r\n";
    let document = YamlSpanDocument::new(raw).unwrap();
    let updated = document
        .set_value(&["settings", "language"], &serde_json::json!("en"))
        .unwrap();
    assert_eq!(updated, "settings:\r\n  language: en  # keep\r\n");
}

#[test]
fn deterministic_emitter_round_trips_unicode_and_nested_values() {
    let value = serde_json::json!({
        "z": "中文",
        "a": {"b": [1, true, "x"]},
    });
    let emitted = emit_yaml_deterministic(&value).unwrap();
    let parsed = parse_yaml_tolerant(&emitted).unwrap();
    assert_eq!(parsed["a"]["b"][2], "x");
    assert_eq!(parsed["z"], "中文");
}
