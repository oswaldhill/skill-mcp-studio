use std::fs;

use sms_skills::native_disable::{
    read_native_disabled, read_native_disabled_from_tool, NativeDisableSpec,
};
use tempfile::tempdir;

#[test]
fn reads_json_yaml_and_toml_markers_and_fails_open() {
    let temp = tempdir().unwrap();
    let json = temp.path().join("state.json");
    fs::write(&json, "{\"disabled\":[\"alpha\",\"beta\",3]}").unwrap();
    let spec = NativeDisableSpec {
        path: json.to_string_lossy().into_owned(),
        format: Some("json".to_string()),
        key_path: vec!["disabled".to_string()],
    };
    let names = read_native_disabled(Some(&spec), temp.path());
    assert!(names.contains("alpha"));
    assert!(names.contains("3"));

    let yaml = temp.path().join("state.yaml");
    fs::write(&yaml, "disabled:\n- gamma\n").unwrap();
    let spec = NativeDisableSpec {
        path: yaml.to_string_lossy().into_owned(),
        format: Some("yaml".to_string()),
        key_path: vec!["disabled".to_string()],
    };
    assert!(read_native_disabled(Some(&spec), temp.path()).contains("gamma"));

    let toml = temp.path().join("state.toml");
    fs::write(&toml, "disabled = [\"delta\"]\n").unwrap();
    let spec = NativeDisableSpec {
        path: toml.to_string_lossy().into_owned(),
        format: Some("toml".to_string()),
        key_path: vec!["disabled".to_string()],
    };
    assert!(read_native_disabled(Some(&spec), temp.path()).contains("delta"));
}

#[test]
fn missing_malformed_and_wrong_shapes_return_empty() {
    let temp = tempdir().unwrap();
    let spec = NativeDisableSpec {
        path: temp
            .path()
            .join("missing.json")
            .to_string_lossy()
            .into_owned(),
        format: Some("json".to_string()),
        key_path: vec!["disabled".to_string()],
    };
    assert!(read_native_disabled(Some(&spec), temp.path()).is_empty());
    let malformed = temp.path().join("bad.json");
    fs::write(&malformed, "{").unwrap();
    let spec = NativeDisableSpec {
        path: malformed.to_string_lossy().into_owned(),
        format: Some("json".to_string()),
        key_path: vec!["disabled".to_string()],
    };
    assert!(read_native_disabled(Some(&spec), temp.path()).is_empty());

    let tool = serde_json::json!({
        "native_disable": {
            "path": "~/.client/state.json",
            "format": "json",
            "key_path": ["disabledSkills"]
        }
    });
    assert!(read_native_disabled_from_tool(&tool, temp.path()).is_empty());
}
