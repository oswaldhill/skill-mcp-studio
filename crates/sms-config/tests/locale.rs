use std::collections::BTreeSet;
use std::fs;

use sms_config::locale::{
    bundle, bundle_dto, import_pack, is_english, list_languages, load_messages, read_setting,
    set_language, template, validate_code, BASE_LANG,
};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use tempfile::tempdir;

fn installed_paths(root: &std::path::Path) -> AppPaths {
    AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(root.join("repo")),
            resource_dir: Some(root.join("resources")),
            local_app_data: None,
            skill_home_root: None,
        },
        root.join("home"),
    )
}

#[test]
fn builtin_packs_are_flat_and_have_identical_key_sets() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let zh = load_messages(&paths, "zh").unwrap();
    let en = load_messages(&paths, "en").unwrap();
    let zh_keys: BTreeSet<_> = zh.keys().cloned().collect();
    let en_keys: BTreeSet<_> = en.keys().cloned().collect();
    assert_eq!(zh_keys, en_keys);
    assert_eq!(BASE_LANG, "zh");
}

#[test]
fn validate_code_rejects_traversal() {
    for bad in ["../etc", "../../x", "a/b", "a\\b", ""] {
        assert!(validate_code(bad).is_err());
    }
    for good in ["zh", "en", "en-GB", "zh-Hant"] {
        assert_eq!(validate_code(good).unwrap(), good);
    }
}

#[test]
fn english_language_codes_are_recognized_without_affecting_chinese_default() {
    for code in ["en", "EN", "en-GB", "en_US"] {
        assert!(is_english(code), "{code}");
    }
    for code in ["", "zh", "zh-CN", "ja", "english"] {
        assert!(!is_english(code), "{code}");
    }
}

#[test]
fn bundle_falls_back_to_base_and_custom_pack_overrides_partial_keys() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let en = bundle(&paths, "en").unwrap();
    assert!(en.missing.is_empty());
    assert_eq!(bundle_dto(&en).code, "en");
    let unknown = bundle(&paths, "xx-not-exist").unwrap();
    assert_eq!(unknown.code, "xx-not-exist");
    assert_eq!(
        unknown.messages.get("nav.overview").map(String::as_str),
        Some("概览")
    );

    fs::create_dir_all(paths.locales_dir()).unwrap();
    fs::write(
        paths.locales_dir().join("xx.json"),
        "{\"_meta\":{\"name\":\"Custom\"},\"nav.overview\":\"Custom Overview\"}\n",
    )
    .unwrap();
    let custom = bundle(&paths, "xx").unwrap();
    assert_eq!(custom.messages["nav.overview"], "Custom Overview");
    assert!(custom.messages.contains_key("nav.settings"));
    assert!(custom.missing.contains(&"nav.settings".to_string()));
}

#[test]
fn template_and_import_validate_keys_and_overwrite() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let tpl = template(&paths, "ja").unwrap();
    assert!(tpl.content.contains("\"_help\""));
    assert!(tpl.content.contains("\"code\": \"ja\""));

    let data = serde_json::json!({
        "_meta": {"name": "日本語"},
        "nav.overview": "概要",
        "nav.overvew.typo": "wrong"
    });
    let result = import_pack(&paths, "ja", &data, false, false).unwrap();
    assert_eq!(result.accepted, 1);
    assert_eq!(result.ignored, vec!["nav.overvew.typo"]);
    assert!(paths.locales_dir().join("ja.json").is_file());
    assert!(import_pack(&paths, "ja", &data, false, false).is_err());
    let overwrite = import_pack(&paths, "ja", &data, true, false).unwrap();
    assert!(overwrite.overwritten);
    assert!(import_pack(&paths, "../etc", &data, true, false).is_err());
    assert!(import_pack(&paths, "ja", &serde_json::json!({"nope": "x"}), true, false).is_err());
}

#[test]
fn language_setting_round_trip_and_languages_view() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.config_path().parent().unwrap()).unwrap();
    fs::write(paths.config_path(), "settings:\n  language: zh\n").unwrap();
    let view = list_languages(&paths).unwrap();
    assert_eq!(view.current, "zh");
    assert!(view.builtin.iter().any(|item| item.code == "en"));
    let mut config = serde_json::json!({});
    assert_eq!(set_language(&paths, &mut config, "en").unwrap(), "en");
    assert_eq!(read_setting(&config), "en");
    assert!(set_language(&paths, &mut config, "not-real").is_err());
    assert_eq!(
        read_setting(&serde_json::json!({"settings":{"language":"../evil"}})),
        "zh"
    );
}
