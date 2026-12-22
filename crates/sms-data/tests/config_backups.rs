use std::fs::{self, File, FileTimes};
use std::path::Path;
use std::time::SystemTime;

use sms_contracts::ErrorCode;
use sms_data::config_backups::{
    create_config_backup, list_config_backups, restore_config_backup, validate_config_text,
    ConfigBackupService, ConfigFormat,
};
use sms_foundation::permissions::mode_matches;
use tempfile::TempDir;

fn temp_dir() -> TempDir {
    tempfile::tempdir().unwrap()
}

fn set_same_mtime(path: &Path) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
        .unwrap();
}

#[test]
fn all_config_backups_are_0600() {
    let temp = temp_dir();
    let fixtures = [
        (
            "client.json",
            ConfigFormat::Json,
            "{\"mcpServers\":{\"s\":{\"auth_token\":\"synthetic-json-token\"}}}\n",
        ),
        (
            "client.yaml",
            ConfigFormat::Yaml,
            "mcpServers:\n  s:\n    auth_token: synthetic-yaml-token\n",
        ),
        (
            "client.toml",
            ConfigFormat::Toml,
            "token = \"synthetic-toml-token\"\n",
        ),
    ];
    for (name, format, original) in fixtures {
        let config_path = temp.path().join(name);
        fs::write(&config_path, original).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&config_path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let created = create_config_backup(&config_path, format).unwrap();
        assert!(created.verified);
        assert!(
            mode_matches(Path::new(&created.path), 0o600).unwrap(),
            "created backup must be 0600: {}",
            created.path
        );

        let modified = format!("{original}# changed: true\n");
        fs::write(&config_path, modified).unwrap();
        let service = ConfigBackupService::new(temp.path().join("transactions"));
        let restored = service
            .restore_by_id(&config_path, format, &created.backup_id, false)
            .unwrap();
        assert_eq!(restored.status, "updated");
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
        let safety = restored.backup.expect("safety backup must be recorded");
        assert!(safety.sensitive);
        assert!(mode_matches(Path::new(&safety.path), 0o600).unwrap());
        let prefix = format!("{name}.bak-");
        for entry in fs::read_dir(temp.path()).unwrap() {
            let path = entry.unwrap().path();
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix))
            {
                assert!(
                    mode_matches(&path, 0o600).unwrap(),
                    "every config backup must be 0600: {}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn lists_only_own_backups_newest_first() {
    let temp = temp_dir();
    let config_path = temp.path().join("mcp.json");
    fs::write(&config_path, "{\"mcpServers\":{}}\n").unwrap();
    let older = temp.path().join("mcp.json.bak-20260920-100000-000000");
    let newer = temp.path().join("mcp.json.bak-20260920-110000-000000");
    fs::write(&older, "{\"mcpServers\":{\"a\":{}}}\n").unwrap();
    fs::write(&newer, "{\"mcpServers\":{\"b\":{}}}\n").unwrap();
    let foreign = temp.path().join("other.json.bak-20260920-120000-000000");
    fs::write(&foreign, "{}\n").unwrap();

    let backups = list_config_backups(&config_path, ConfigFormat::Json).unwrap();
    assert_eq!(
        backups
            .iter()
            .map(|entry| entry.backup_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "mcp.json.bak-20260920-110000-000000",
            "mcp.json.bak-20260920-100000-000000"
        ]
    );
    assert!(backups.iter().all(|entry| entry.verified));
    assert_eq!(backups[0].size, fs::metadata(&newer).unwrap().len());
    assert!(backups[0].mtime.is_some());
}

#[test]
fn order_survives_identical_mtime_and_inode_order() {
    let temp = temp_dir();
    let config_path = temp.path().join("mcp.json");
    fs::write(&config_path, "{\"mcpServers\":{}}\n").unwrap();
    let newest = temp.path().join("mcp.json.bak-20260920-120000-123456-0003");
    let middle = temp.path().join("mcp.json.bak-20260920-110000-000000");
    let oldest = temp
        .path()
        .join("mcp.json.bak-20260920T100000.000000Z-aaaaaaaa");
    for path in [&newest, &middle, &oldest] {
        fs::write(path, "{\"mcpServers\":{}}\n").unwrap();
        set_same_mtime(path);
    }
    let backups = list_config_backups(&config_path, ConfigFormat::Json).unwrap();
    assert_eq!(
        backups
            .iter()
            .map(|entry| entry.backup_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "mcp.json.bak-20260920-120000-123456-0003",
            "mcp.json.bak-20260920-110000-000000",
            "mcp.json.bak-20260920T100000.000000Z-aaaaaaaa"
        ]
    );
}

#[test]
fn restore_overwrites_and_backs_up_current_first() {
    let temp = temp_dir();
    let config_path = temp.path().join("mcp.json");
    let current = "{\"mcpServers\":{\"a\":{}}}\n";
    let backup = "{\"mcpServers\":{\"a\":{},\"b\":{}}}\n";
    fs::write(&config_path, current).unwrap();
    let backup_path = temp.path().join("mcp.json.bak-20260920-100000-000000");
    fs::write(&backup_path, backup).unwrap();

    let result = restore_config_backup(
        &config_path,
        ConfigFormat::Json,
        &backup_path,
        false,
        &temp.path().join("transactions"),
    )
    .unwrap();
    assert_eq!(result.status, "updated");
    assert_eq!(fs::read_to_string(&config_path).unwrap(), backup);
    let safety = result
        .backup
        .expect("current config backup must be created");
    assert!(Path::new(&safety.path).is_file());
    assert_eq!(fs::read_to_string(&safety.path).unwrap(), current);
    assert!(mode_matches(Path::new(&safety.path), 0o600).unwrap());
}

#[test]
fn refuses_backup_of_another_config() {
    let temp = temp_dir();
    let config_path = temp.path().join("mcp.json");
    fs::write(&config_path, "{\"mcpServers\":{\"a\":{}}}\n").unwrap();
    let foreign = temp.path().join("other.json.bak-20260920-100000-000000");
    fs::write(&foreign, "{\"mcpServers\":{}}\n").unwrap();
    let before = fs::read_to_string(&config_path).unwrap();
    let service = ConfigBackupService::new(temp.path().join("transactions"));
    let error = service
        .restore_by_id(
            &config_path,
            ConfigFormat::Json,
            "other.json.bak-20260920-100000-000000",
            false,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert_eq!(fs::read_to_string(&config_path).unwrap(), before);
}

#[test]
fn refuses_unparsable_backup() {
    let temp = temp_dir();
    let config_path = temp.path().join("mcp.json");
    fs::write(&config_path, "{\"mcpServers\":{\"a\":{}}}\n").unwrap();
    let bad = temp.path().join("mcp.json.bak-20260920-100000-000000");
    fs::write(&bad, "{ broken").unwrap();
    let before = fs::read_to_string(&config_path).unwrap();
    let error = restore_config_backup(
        &config_path,
        ConfigFormat::Json,
        &bad,
        false,
        &temp.path().join("transactions"),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::ConfigError);
    assert_eq!(fs::read_to_string(&config_path).unwrap(), before);
}

#[test]
fn dry_run_does_not_write() {
    let temp = temp_dir();
    let config_path = temp.path().join("mcp.json");
    let current = "{\"mcpServers\":{\"a\":{}}}\n";
    let backup = "{\"mcpServers\":{\"b\":{}}}\n";
    fs::write(&config_path, current).unwrap();
    let backup_path = temp.path().join("mcp.json.bak-20260920-100000-000000");
    fs::write(&backup_path, backup).unwrap();
    let before_entries = fs::read_dir(temp.path()).unwrap().count();

    let result = restore_config_backup(
        &config_path,
        ConfigFormat::Json,
        &backup_path,
        true,
        &temp.path().join("transactions"),
    )
    .unwrap();
    assert_eq!(result.status, "dry-run");
    assert_eq!(fs::read_to_string(&config_path).unwrap(), current);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), before_entries);
    assert!(!temp.path().join("transactions").exists());
}

#[test]
fn restore_cordis_yaml_acp_backup_roundtrip() {
    let temp = temp_dir();
    let config_path = temp.path().join("cordis.patch.yml");
    let original =
        "# ACP profile header\n- id: llm-pi-ai\n  config:\n    resolver: !!js \"() => `route`\"\n";
    let current = format!(
        "{original}- id: mcp-hermes\n  config:\n    serverName: hermes\n    url: https://example.invalid/mcp\n"
    );
    let backup_path = temp
        .path()
        .join("cordis.patch.yml.bak-20261221-100000-000000");
    fs::write(&backup_path, original).unwrap();
    fs::write(&config_path, current.as_bytes()).unwrap();

    let result = restore_config_backup(
        &config_path,
        ConfigFormat::CordisYaml,
        &backup_path,
        false,
        &temp.path().join("transactions"),
    )
    .unwrap();
    assert_eq!(result.status, "updated");
    assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
    assert_eq!(
        fs::read_to_string(&result.backup.unwrap().path).unwrap(),
        current
    );
}

#[test]
fn refuses_unparsable_cordis_backup_as_structured_error() {
    let temp = temp_dir();
    let config_path = temp.path().join("cordis.patch.yml");
    fs::write(
        &config_path,
        "- id: mcp-hermes\n  config:\n    serverName: hermes\n",
    )
    .unwrap();
    let bad = temp
        .path()
        .join("cordis.patch.yml.bak-20261221-100000-000000");
    fs::write(&bad, "- id: [broken\n").unwrap();
    let before = fs::read_to_string(&config_path).unwrap();
    let error = restore_config_backup(
        &config_path,
        ConfigFormat::CordisYaml,
        &bad,
        false,
        &temp.path().join("transactions"),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::ConfigError);
    assert_eq!(fs::read_to_string(&config_path).unwrap(), before);
}

#[test]
fn structured_validation_rejects_bad_toml_and_accepts_yaml() {
    assert_eq!(
        ConfigFormat::from_name("reasonix"),
        Some(ConfigFormat::Json)
    );
    assert_eq!(
        ConfigFormat::from_name("reasonix_toml"),
        Some(ConfigFormat::Toml)
    );
    let temp = temp_dir();
    let bad = temp.path().join("bad.toml");
    fs::write(&bad, "key = [unterminated\n").unwrap();
    assert_eq!(
        create_config_backup(&bad, ConfigFormat::Toml)
            .unwrap_err()
            .code,
        ErrorCode::ConfigError
    );
    let good = temp.path().join("good.yaml");
    fs::write(
        &good,
        "mcpServers:\n  one:\n    url: https://example.invalid/mcp\n",
    )
    .unwrap();
    assert!(create_config_backup(&good, ConfigFormat::Yaml).is_ok());
}

#[test]
fn jsonc_validation_preserves_utf8_and_rejects_multidoc_yaml() {
    let jsonc = "{\n  // 合成注释\n  \"label\": \"配置\",\n  /* block */\n  \"url\": \"https://example.invalid/mcp\"\n}\n";
    assert!(validate_config_text(ConfigFormat::Jsonc, jsonc).is_ok());
    assert_eq!(
        validate_config_text(ConfigFormat::Jsonc, "{ broken")
            .unwrap_err()
            .code,
        ErrorCode::ConfigError
    );
    assert_eq!(
        validate_config_text(ConfigFormat::Yaml, "a: 1\n---\nb: 2\n")
            .unwrap_err()
            .code,
        ErrorCode::ConfigError
    );
    let cordis_fixture = include_str!("../../../fixtures/parity/config/cordis_js.yml");
    assert!(validate_config_text(ConfigFormat::CordisYaml, cordis_fixture).is_ok());
}
