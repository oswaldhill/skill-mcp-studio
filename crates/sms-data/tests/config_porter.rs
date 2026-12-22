use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};
use sms_contracts::{ErrorCode, ExportConfigTarget, ImportConfigSource, PathGrantToken};
use sms_data::config_porter::{self, ConfigPorter, EXPORT_KIND, EXPORT_SCHEMA_VERSION, REDACTED};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::permissions::mode_matches;
use tempfile::TempDir;

const TRUNK: &str = "# keep this comment\nschema_version: 1\nsettings:\n  patrol_enabled: false\n  patrol_interval_minutes: 15\n  language: zh\n";

fn temp_paths() -> (TempDir, AppPaths) {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let data = repo.join("data");
    let home = temp.path().join("home");
    let resources = repo.join("resources");
    for directory in [&repo, &data, &home, &resources] {
        fs::create_dir_all(directory).unwrap();
    }
    let paths = AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo),
            resource_dir: Some(resources),
            local_app_data: None,
            skill_home_root: Some(home.clone()),
        },
        home,
    );
    (temp, paths)
}

fn token(value: &str) -> PathGrantToken {
    serde_json::from_str(&format!("\"{value}\"")).unwrap()
}

fn write_export(temp: &TempDir, name: &str, value: &Value) -> PathBuf {
    let path = temp.path().join(name);
    fs::write(&path, serde_json::to_string_pretty(value).unwrap() + "\n").unwrap();
    path
}

fn package_value(with_token: bool, with_discovered: bool) -> Value {
    let mut value = json!({
        "app_version": "0.60.0",
        "config": {
            "active_profile": "prod",
            "auto_discover": {"enabled": true},
            "unified_skills_dir": "~/skills-prod",
            "settings": {
                "patrol_enabled": true,
                "patrol_interval_minutes": 30
            },
            "disabled_tools": null
        },
        "exported_at": "2026-12-20T00:00:00Z",
        "kind": EXPORT_KIND,
        "profiles": {
            "prod": {
                "name": "prod",
                "url": "https://example.invalid/mcp"
            }
        },
        "schema_version": EXPORT_SCHEMA_VERSION
    });
    if with_token {
        value["profiles"]["prod"]["auth_token"] = Value::String(REDACTED.to_string());
    }
    if with_discovered {
        value["discovered_tools"] = json!([
            {"name": ".cc-switch", "type": "AI Assistant", "skills_paths": ["~/.cc-switch/skills"]}
        ]);
    }
    value
}

fn yaml_value(text: &str) -> Value {
    fn convert(value: &yaml_rust2::Yaml) -> Value {
        match value {
            yaml_rust2::Yaml::Null => Value::Null,
            yaml_rust2::Yaml::Boolean(value) => Value::Bool(*value),
            yaml_rust2::Yaml::Integer(value) => Value::Number((*value).into()),
            yaml_rust2::Yaml::Real(value) => Value::String(value.clone()),
            yaml_rust2::Yaml::String(value) => Value::String(value.clone()),
            yaml_rust2::Yaml::Array(items) => Value::Array(items.iter().map(convert).collect()),
            yaml_rust2::Yaml::Hash(values) => {
                let mut map = serde_json::Map::new();
                for (key, value) in values {
                    map.insert(
                        match key {
                            yaml_rust2::Yaml::String(value) => value.clone(),
                            yaml_rust2::Yaml::Integer(value) => value.to_string(),
                            yaml_rust2::Yaml::Boolean(value) => value.to_string(),
                            _ => "unknown".to_string(),
                        },
                        convert(value),
                    );
                }
                Value::Object(map)
            }
            _ => Value::Null,
        }
    }
    let docs = yaml_rust2::YamlLoader::load_from_str(text).unwrap();
    docs.first().map(convert).unwrap_or(Value::Null)
}

#[test]
fn resolve_port_path_expands_tilde_and_icloud_alias() {
    let (temp, paths) = temp_paths();
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    assert_eq!(
        porter.resolve_port_path("~/x.json").unwrap(),
        paths.user_home().join("x.json")
    );
    let icloud = porter.resolve_port_path("icloud").unwrap();
    assert_eq!(
        icloud,
        paths.user_home().join(
            "Library/Mobile Documents/com~apple~CloudDocs/skill-mcp-studio/config-export.json"
        )
    );
    assert!(icloud.starts_with(temp.path()));

    let off_macos = ConfigPorter::with_platform(paths.clone(), false);
    assert_eq!(
        off_macos.resolve_port_path("icloud").unwrap_err().code,
        ErrorCode::BlockedPolicy
    );

    let resolved = config_porter::resolve_export_target(
        &ExportConfigTarget::Path(token("selected")),
        paths.user_home(),
        true,
        |_| Ok(PathBuf::from("/synthetic/selected.json")),
    )
    .unwrap();
    assert_eq!(resolved, PathBuf::from("/synthetic/selected.json"));
    let called = std::cell::Cell::new(false);
    let error = config_porter::resolve_import_source(
        &ImportConfigSource::ICloud,
        paths.user_home(),
        false,
        |_| {
            called.set(true);
            Ok(PathBuf::from("/unused"))
        },
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!called.get());
}

#[test]
fn export_payload_structure_and_redaction() {
    let (temp, paths) = temp_paths();
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let config = json!({
        "active_profile": "prod",
        "auto_discover": {"enabled": true},
        "unified_skills_dir": "~/skills-prod",
        "settings": {"patrol_enabled": true},
        "disabled_tools": ["Cursor"],
        "profiles": {
            "secret-endpoint": {
                "name": "sec",
                "url": "https://example.invalid/mcp",
                "auth_token": "real-synthetic-secret"
            }
        }
    });
    let discovered = vec![json!({"name": ".cc-switch"})];
    let out = temp.path().join("export.json");
    let result = porter
        .export_config(
            &ExportConfigTarget::Path(token("out")),
            &config,
            Some(&discovered),
            true,
            false,
            |_| Ok(out.clone()),
        )
        .unwrap();
    assert_eq!(result.status, "ok");
    let written = fs::read_to_string(&out).unwrap();
    let parsed: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(parsed["kind"], EXPORT_KIND);
    assert_eq!(parsed["schema_version"], EXPORT_SCHEMA_VERSION);
    assert!(parsed["exported_at"].is_string());
    assert!(parsed["app_version"].is_string());
    assert_eq!(parsed["config"]["active_profile"], "prod");
    assert_eq!(
        parsed["profiles"]["secret-endpoint"]["auth_token"],
        REDACTED
    );
    assert_eq!(parsed["discovered_tools"].as_array().unwrap().len(), 1);
    assert!(!written.contains("real-synthetic-secret"));

    let no_discovered = temp.path().join("export-no-discovered.json");
    porter
        .export_config(
            &ExportConfigTarget::Path(token("out")),
            &config,
            Some(&discovered),
            false,
            false,
            |_| Ok(no_discovered.clone()),
        )
        .unwrap();
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&no_discovered).unwrap()).unwrap();
    assert!(parsed.get("discovered_tools").is_none());

    let dry_path = temp.path().join("dry/export.json");
    let dry = porter
        .export_config(
            &ExportConfigTarget::Path(token("out")),
            &config,
            Some(&discovered),
            true,
            true,
            |_| Ok(dry_path.clone()),
        )
        .unwrap();
    assert_eq!(dry.status, "dry-run");
    assert!(!dry_path.exists());
    assert_eq!(
        dry.payload.profiles["secret-endpoint"]["auth_token"],
        REDACTED
    );

    let fixture = include_bytes!("../../../fixtures/parity/data/export/redacted.json");
    let fixture_package = config_porter::read_export_bytes(fixture).unwrap();
    assert_eq!(fixture_package.profiles["example"]["auth_token"], REDACTED);
}

#[test]
fn import_writes_overlay_and_trunk_channels() {
    let (temp, paths) = temp_paths();
    fs::write(paths.config_path(), TRUNK).unwrap();
    fs::write(
        paths.local_overrides_path(),
        "active_profile: k8s-uat\ndisabled_tools:\n  - ZZProbeAgent\n",
    )
    .unwrap();
    fs::write(
        paths.discovered_tools_path(),
        "- name: .existing\n  type: X\n",
    )
    .unwrap();
    let source = write_export(&temp, "incoming.json", &package_value(false, true));
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let result = porter
        .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
            Ok(source.clone())
        })
        .unwrap();
    assert_eq!(result.status, "ok");
    assert!(result
        .changes
        .iter()
        .any(|change| change.contains("active_profile")));
    assert!(result
        .changes
        .iter()
        .any(|change| change.contains("settings")));
    assert!(result
        .changes
        .iter()
        .any(|change| change.contains("discovered_tools")));

    let overlay = yaml_value(&fs::read_to_string(paths.local_overrides_path()).unwrap());
    assert_eq!(overlay["active_profile"], "prod");
    assert_eq!(overlay["auto_discover"]["enabled"], true);
    assert_eq!(overlay["unified_skills_dir"], "~/skills-prod");
    assert_eq!(overlay["disabled_tools"], json!(["ZZProbeAgent"]));
    assert_eq!(
        overlay["profiles"]["prod"]["url"],
        "https://example.invalid/mcp"
    );

    let trunk_raw = fs::read_to_string(paths.config_path()).unwrap();
    assert!(trunk_raw.contains("# keep this comment"));
    assert!(trunk_raw.contains("schema_version: 1"));
    let trunk = yaml_value(&trunk_raw);
    assert_eq!(trunk["settings"]["patrol_enabled"], true);
    assert_eq!(trunk["settings"]["patrol_interval_minutes"], 30);
    assert_eq!(trunk["settings"]["language"], "zh");

    let discovered = yaml_value(&fs::read_to_string(paths.discovered_tools_path()).unwrap());
    let names: Vec<&str> = discovered
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert_eq!(names, vec![".existing", ".cc-switch"]);

    assert!(result.backups.contains_key("overlay"));
    assert!(result.backups.contains_key("config"));
    assert!(result.backups.contains_key("discovered"));
    for (label, backup) in &result.backups {
        assert!(
            std::path::Path::new(&backup.path).is_file(),
            "{label} backup missing"
        );
        assert!(backup.sensitive);
        assert!(mode_matches(std::path::Path::new(&backup.path), 0o600).unwrap());
    }
}

#[test]
fn none_value_does_not_wipe_local_overlay_key() {
    let (temp, paths) = temp_paths();
    fs::write(paths.config_path(), TRUNK).unwrap();
    fs::write(
        paths.local_overrides_path(),
        "disabled_tools:\n  - ZZProbeAgent\n",
    )
    .unwrap();
    let source = write_export(&temp, "incoming.json", &package_value(false, false));
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    porter
        .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
            Ok(source.clone())
        })
        .unwrap();
    let overlay = yaml_value(&fs::read_to_string(paths.local_overrides_path()).unwrap());
    assert_eq!(overlay["disabled_tools"], json!(["ZZProbeAgent"]));
}

#[test]
fn redacted_token_is_skipped_and_local_kept() {
    let (temp, paths) = temp_paths();
    fs::write(paths.config_path(), TRUNK).unwrap();
    fs::write(
        paths.local_overrides_path(),
        "active_profile: k8s-uat\nprofiles:\n  prod:\n    name: prod\n    url: https://old.invalid/mcp\n    auth_token: local-secret\n",
    )
    .unwrap();
    let source = write_export(&temp, "incoming.json", &package_value(true, false));
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let result = porter
        .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
            Ok(source.clone())
        })
        .unwrap();
    let overlay = yaml_value(&fs::read_to_string(paths.local_overrides_path()).unwrap());
    assert_eq!(
        overlay["profiles"]["prod"]["url"],
        "https://example.invalid/mcp"
    );
    assert_eq!(overlay["profiles"]["prod"]["auth_token"], "local-secret");
    assert!(result.skipped_tokens.is_empty());
}

#[test]
fn redacted_token_is_flagged_when_local_missing() {
    let (temp, paths) = temp_paths();
    fs::write(paths.config_path(), TRUNK).unwrap();
    fs::write(paths.local_overrides_path(), "active_profile: k8s-uat\n").unwrap();
    let source = write_export(&temp, "incoming.json", &package_value(true, false));
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let result = porter
        .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
            Ok(source.clone())
        })
        .unwrap();
    assert_eq!(result.skipped_tokens, vec!["prod".to_string()]);
    let overlay = yaml_value(&fs::read_to_string(paths.local_overrides_path()).unwrap());
    assert!(overlay["profiles"]["prod"].get("auth_token").is_none());
}

#[test]
fn dry_run_reports_plan_without_writing() {
    let (temp, paths) = temp_paths();
    fs::write(paths.config_path(), TRUNK).unwrap();
    fs::write(paths.local_overrides_path(), "active_profile: k8s-uat\n").unwrap();
    let source = write_export(&temp, "incoming.json", &package_value(false, true));
    let before_config = fs::read_to_string(paths.config_path()).unwrap();
    let before_overlay = fs::read_to_string(paths.local_overrides_path()).unwrap();
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let result = porter
        .import_config(&ImportConfigSource::Path(token("src")), true, |_| {
            Ok(source.clone())
        })
        .unwrap();
    assert_eq!(result.status, "dry-run");
    assert!(result
        .changes
        .iter()
        .any(|change| change.contains("active_profile")));
    assert!(result
        .changes
        .iter()
        .any(|change| change.contains("settings")));
    assert!(result.backups.is_empty());
    assert_eq!(
        fs::read_to_string(paths.config_path()).unwrap(),
        before_config
    );
    assert_eq!(
        fs::read_to_string(paths.local_overrides_path()).unwrap(),
        before_overlay
    );
    assert!(!paths.transaction_log_dir().exists());
}

#[test]
fn same_values_are_noop() {
    let (temp, paths) = temp_paths();
    fs::write(
        paths.config_path(),
        "schema_version: 1\nsettings:\n  patrol_enabled: true\n  patrol_interval_minutes: 30\n",
    )
    .unwrap();
    fs::write(
        paths.local_overrides_path(),
        "active_profile: prod\nauto_discover:\n  enabled: true\nunified_skills_dir: ~/skills-prod\nprofiles:\n  prod:\n    name: prod\n    url: https://example.invalid/mcp\n",
    )
    .unwrap();
    let source = write_export(&temp, "incoming.json", &package_value(false, false));
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let result = porter
        .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
            Ok(source.clone())
        })
        .unwrap();
    assert_eq!(result.status, "ok");
    assert!(result.changes.is_empty());
    assert!(result.backups.is_empty());
}

#[test]
fn invalid_kind_and_schema_are_rejected_without_writing() {
    let (temp, paths) = temp_paths();
    fs::write(paths.config_path(), TRUNK).unwrap();
    fs::write(paths.local_overrides_path(), "active_profile: local\n").unwrap();
    let bad_kind = temp.path().join("bad-kind.json");
    fs::write(
        &bad_kind,
        json!({"kind": "something-else", "schema_version": 1}).to_string(),
    )
    .unwrap();
    let bad_schema = temp.path().join("bad-schema.json");
    fs::write(
        &bad_schema,
        json!({"kind": EXPORT_KIND, "schema_version": 99}).to_string(),
    )
    .unwrap();
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    assert_eq!(
        porter
            .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
                Ok(bad_kind.clone())
            })
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        porter
            .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
                Ok(bad_schema.clone())
            })
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedFormat
    );
    assert_eq!(
        fs::read_to_string(paths.local_overrides_path()).unwrap(),
        "active_profile: local\n"
    );
}

#[test]
fn export_then_import_roundtrip_and_missing_file() {
    let (temp, paths) = temp_paths();
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let config = json!({
        "active_profile": "prod",
        "auto_discover": {"enabled": true},
        "unified_skills_dir": "~/skills-prod",
        "settings": {"patrol_enabled": true, "patrol_interval_minutes": 30},
        "profiles": {"prod": {"name": "prod", "url": "https://example.invalid/mcp"}}
    });
    let exported_path = temp.path().join("roundtrip.json");
    porter
        .export_config(
            &ExportConfigTarget::Path(token("out")),
            &config,
            None,
            false,
            false,
            |_| Ok(exported_path.clone()),
        )
        .unwrap();

    let (second_temp, second_paths) = temp_paths();
    fs::write(second_paths.config_path(), "schema_version: 1\n").unwrap();
    let second = ConfigPorter::with_platform(second_paths.clone(), true);
    let result = second
        .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
            Ok(exported_path.clone())
        })
        .unwrap();
    assert_eq!(result.status, "ok");
    let overlay = yaml_value(&fs::read_to_string(second_paths.local_overrides_path()).unwrap());
    assert_eq!(overlay["active_profile"], "prod");
    let trunk = yaml_value(&fs::read_to_string(second_paths.config_path()).unwrap());
    assert_eq!(trunk["settings"]["patrol_enabled"], true);
    assert_eq!(trunk["settings"]["patrol_interval_minutes"], 30);

    let missing = second_temp.path().join("missing.json");
    assert_eq!(
        second
            .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
                Ok(missing.clone())
            })
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
}

#[test]
fn export_dry_run_returns_full_redacted_payload() {
    let (temp, paths) = temp_paths();
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let config = json!({
        "active_profile": "prod",
        "profiles": {"prod": {"auth_token": "synthetic-inline-secret"}}
    });
    let out = temp.path().join("never-written.json");
    let result = porter
        .export_config(
            &ExportConfigTarget::Path(token("out")),
            &config,
            None,
            false,
            true,
            |_| Ok(out.clone()),
        )
        .unwrap();
    assert_eq!(result.status, "dry-run");
    assert_eq!(result.payload.profiles["prod"]["auth_token"], REDACTED);
    assert!(!out.exists());
    let serialized = serde_json::to_string(&result.payload).unwrap();
    assert!(serialized.contains(EXPORT_KIND));
    assert!(!serialized.contains("synthetic-inline-secret"));
}

#[test]
fn export_config_file_merges_overlay_and_default_discovered() {
    let (temp, paths) = temp_paths();
    let trunk_value = "trunk_fixture_value";
    let overlay_value = "overlay_fixture_value";
    fs::write(
        paths.config_path(),
        format!(
            "settings:\n  language: zh\nprofiles:\n  trunk-only:\n    url: https://example.invalid/trunk\n  shared:\n    url: https://example.invalid/old\n    auth_token: {trunk_value}\n"
        ),
    )
    .unwrap();
    fs::write(
        paths.local_overrides_path(),
        format!(
            "active_profile: overlay\nprofiles:\n  shared:\n    url: https://example.invalid/overlay\n    auth_token: {overlay_value}\n  overlay-only:\n    url: https://example.invalid/overlay-profile\n"
        ),
    )
    .unwrap();
    fs::write(paths.discovered_tools_path(), "- name: synthetic-client\n").unwrap();

    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let out = temp.path().join("merged-export.json");
    let result = porter
        .export_config_file(
            &ExportConfigTarget::Path(token("out")),
            &paths.config_path(),
            None,
            true,
            false,
            |_| Ok(out.clone()),
        )
        .unwrap();
    assert_eq!(result.status, "ok");
    assert_eq!(
        result.payload.config.get("active_profile"),
        Some(&json!("overlay"))
    );
    assert_eq!(
        result.payload.profiles["shared"]["url"],
        "https://example.invalid/overlay"
    );
    assert_eq!(result.payload.profiles["shared"]["auth_token"], REDACTED);
    assert!(result.payload.profiles.contains_key("trunk-only"));
    assert!(result.payload.profiles.contains_key("overlay-only"));
    assert_eq!(
        result.payload.discovered_tools.unwrap()[0]["name"],
        "synthetic-client"
    );

    let written = fs::read_to_string(&out).unwrap();
    assert!(!written.contains(trunk_value));
    assert!(!written.contains(overlay_value));
}

#[test]
fn non_object_profiles_are_preserved_on_export_and_import() {
    let mut profiles = serde_json::Map::new();
    profiles.insert("scalar".to_string(), json!("kept"));
    assert_eq!(
        config_porter::redact_profiles(&profiles)["scalar"],
        json!("kept")
    );

    let (_temp, paths) = temp_paths();
    fs::write(paths.config_path(), TRUNK).unwrap();
    let mut package = package_value(false, false);
    package["profiles"] = json!({"scalar": "kept"});
    let bytes = serde_json::to_vec(&package).unwrap();
    let parsed = config_porter::read_export_bytes(&bytes).unwrap();
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    porter.import_package(&parsed, false).unwrap();
    let overlay = yaml_value(&fs::read_to_string(paths.local_overrides_path()).unwrap());
    assert_eq!(overlay["profiles"]["scalar"], json!("kept"));
}

#[test]
fn import_rewrites_inline_settings_without_corrupting_yaml() {
    let (temp, paths) = temp_paths();
    fs::write(
        paths.config_path(),
        "# header comment\nschema_version: 1\nsettings: { patrol_enabled: false, language: zh }\nother: keep\n",
    )
    .unwrap();
    let source = write_export(&temp, "incoming.json", &package_value(false, false));
    let porter = ConfigPorter::with_platform(paths.clone(), true);
    let result = porter
        .import_config(&ImportConfigSource::Path(token("src")), false, |_| {
            Ok(source.clone())
        })
        .unwrap();
    assert!(result
        .changes
        .iter()
        .any(|change| change == "settings.patrol_enabled"));
    let raw = fs::read_to_string(paths.config_path()).unwrap();
    assert!(raw.contains("# header comment"));
    assert!(raw.contains("other: keep"));
    let trunk = yaml_value(&raw);
    assert_eq!(trunk["settings"]["patrol_enabled"], true);
    assert_eq!(trunk["settings"]["patrol_interval_minutes"], 30);
    assert_eq!(trunk["settings"]["language"], "zh");
    assert_eq!(trunk["other"], "keep");
}
