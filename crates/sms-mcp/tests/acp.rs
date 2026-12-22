use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use sms_contracts::receipt::ReceiptStatus;
use sms_contracts::{AppError, OperationJournal, OperationPage, OperationReceipt, SecretState};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::{
    AllowedRoots, FakeSecretStore, PathPolicy, SecretFileStore, SecretKey, SecretStore,
    SecretValue, SymlinkPolicy,
};
use sms_mcp::acp::{
    acp_primary_target, acp_read_only_candidates, dsh_tool_descriptor,
    dsh_tool_descriptor_for_home, write_acp_profile_endpoint, ACP_PRIMARY_DISPLAY,
    ACP_PRIMARY_RELATIVE,
};
use sms_mcp::render::parse_yaml_document;
use sms_mcp::{write_acp_endpoint, DshAcpWorkspace};

#[derive(Default)]
struct RecordingJournal {
    receipts: Mutex<Vec<OperationReceipt>>,
}

impl OperationJournal for RecordingJournal {
    fn append(&self, receipt: &mut OperationReceipt) -> Result<(), AppError> {
        self.receipts.lock().unwrap().push(receipt.clone());
        Ok(())
    }

    fn get(&self, _id: &str) -> Result<Option<OperationReceipt>, AppError> {
        Ok(None)
    }

    fn list(&self, _cursor: Option<&str>, _limit: usize) -> Result<OperationPage, AppError> {
        Ok(OperationPage {
            has_more: false,
            items: Vec::new(),
            next_cursor: None,
        })
    }
}

#[derive(Default)]
struct SpySecretStore {
    inner: FakeSecretStore,
    gets: AtomicUsize,
}

impl SpySecretStore {
    fn seed(&self, key: SecretKey, value: &str) {
        self.inner.seed(key, SecretValue::from_utf8(value));
    }

    fn fail_with(&self, state: Option<SecretState>) {
        self.inner.fail_with(state);
    }
}

impl SecretStore for SpySecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, AppError> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        self.inner.get(key)
    }

    fn set(&self, key: &SecretKey, value: SecretValue) -> Result<(), AppError> {
        self.inner.set(key, value)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), AppError> {
        self.inner.delete(key)
    }

    fn state(&self, key: &SecretKey) -> SecretState {
        self.inner.state(key)
    }
}

fn paths_for(home: &Path) -> AppPaths {
    let repo = home.join("repo");
    fs::create_dir_all(&repo).expect("repo");
    AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::current(),
            repo_root: Some(repo.clone()),
            resource_dir: Some(repo.join("resources")),
            local_app_data: Some(home.join("local-app-data")),
            skill_home_root: Some(home.to_path_buf()),
        },
        home.to_path_buf(),
    )
}

fn policy_for(root: &Path) -> PathPolicy {
    PathPolicy::new(
        AllowedRoots::new(vec![root.to_path_buf()]),
        SymlinkPolicy::RejectSymlink,
    )
}

fn backup_paths(root: &Path) -> Vec<PathBuf> {
    fn visit(dir: &Path, output: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                visit(&path, output);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(".bak-"))
            {
                output.push(path);
            }
        }
    }
    let mut output = Vec::new();
    visit(root, &mut output);
    output.sort();
    output
}

fn write_workspace(home: &Path, secrets: Arc<dyn SecretStore>) -> (DshAcpWorkspace, PathBuf) {
    let dsh_home = home.join(".dsh");
    fs::create_dir_all(&dsh_home).expect("dsh home");
    let workspace = DshAcpWorkspace::new(&dsh_home, policy_for(home), secrets);
    (workspace, dsh_home)
}

fn assert_crlf_only(text: &str) {
    assert!(
        !text.replace("\r\n", "").contains('\n'),
        "found a bare LF in CRLF-preserving output"
    );
}

#[test]
fn acp_primary_target_is_fixed_and_candidates_remain_read_only() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let paths = paths_for(home);
    let primary = home.join(".dsh").join(ACP_PRIMARY_RELATIVE);
    assert_eq!(acp_primary_target(&paths), primary);

    let descriptor = dsh_tool_descriptor();
    assert_eq!(descriptor["config_path"], ACP_PRIMARY_DISPLAY);
    let descriptor_candidates = descriptor["config_candidates"]
        .as_array()
        .expect("descriptor candidates");
    assert_eq!(descriptor_candidates.len(), 3);
    assert!(descriptor_candidates.iter().all(|candidate| {
        candidate["path"]
            .as_str()
            .is_some_and(|path| path.starts_with("~/.dsh/"))
    }));
    let for_home = dsh_tool_descriptor_for_home(home);
    assert_eq!(
        for_home["config_path"].as_str(),
        Some(primary.to_string_lossy().as_ref())
    );

    let dsh_home = home.join(".dsh");
    let acp_dir = dsh_home.join("profiles").join("acp");
    let desktop_dir = dsh_home.join("profiles").join("desktop");
    let web_dir = dsh_home.join("profiles").join("web");
    for dir in [&acp_dir, &desktop_dir, &web_dir] {
        fs::create_dir_all(dir).expect("profile dir");
    }
    fs::write(
        &primary,
        concat!(
            "# primary comment\n",
            "- id: mcp-primary\n",
            "  config:\n",
            "    serverName: primary\n",
            "    transport: streamable-http\n",
            "    url: https://primary.example.invalid/mcp\n",
        ),
    )
    .expect("primary");
    let desktop_user = "synthetic-desktop-account";
    let desktop_query = "query-desktop-synthetic";
    let desktop_path = desktop_dir.join("cordis.patch.yml");
    fs::write(
        &desktop_path,
        format!(
            "# desktop comment\n- id: mcp-desktop\n  config:\n    serverName: desktop\n    url: https://{desktop_user}:{desktop_query}@desktop.example.invalid/mcp?token={desktop_query}\n"
        ),
    )
    .expect("desktop");
    let web_path = web_dir.join("cordis.patch.yml");
    fs::write(
        &web_path,
        concat!(
            "# web comment\n",
            "- id: keep-js\n",
            "  config:\n",
            "    resolver: !!js process.env.DISABLE === '1'\n",
            "- id: mcp-web\n",
            "  config:\n",
            "    serverName: web\n",
            "    url: https://web.example.invalid/mcp\n",
        ),
    )
    .expect("web");
    let legacy_path = dsh_home.join("mcp.json");
    let command_secret = "synthetic-command-secret";
    fs::write(
        &legacy_path,
        json!({
            "mcpServers": {
                "legacy": {
                    "command": format!("npx --token {command_secret} synthetic"),
                    "args": ["--api-key", command_secret]
                }
            }
        })
        .to_string(),
    )
    .expect("legacy");

    let before_primary = fs::read(&primary).expect("primary bytes");
    let before_desktop = fs::read(&desktop_path).expect("desktop bytes");
    let before_web = fs::read(&web_path).expect("web bytes");
    let before_legacy = fs::read(&legacy_path).expect("legacy bytes");

    let workspace = DshAcpWorkspace::new(
        &dsh_home,
        policy_for(home),
        Arc::new(FakeSecretStore::new()),
    );
    let candidates = workspace.candidates();
    assert_eq!(
        candidates
            .iter()
            .map(|candidate| candidate.profile.as_str())
            .collect::<Vec<_>>(),
        vec!["desktop", "web", "mcp"]
    );
    assert!(candidates.iter().all(|candidate| !candidate.writable));
    assert!(candidates.iter().all(|candidate| candidate.exists));
    assert_eq!(acp_read_only_candidates(&paths).len(), 3);

    let view = workspace.view().expect("view");
    assert!(view.primary_exists);
    assert_eq!(
        view.primary_target,
        workspace.primary_target().to_string_lossy()
    );
    let primary_server = view
        .primary_servers
        .iter()
        .find(|server| server.name == "primary")
        .expect("primary server");
    assert!(!primary_server.read_only);
    assert_eq!(primary_server.source, "acp");
    assert_eq!(
        primary_server.url.as_deref(),
        Some("https://primary.example.invalid/mcp")
    );
    let desktop_server = view
        .candidate_servers
        .iter()
        .find(|server| server.name == "desktop")
        .expect("desktop server");
    assert!(desktop_server.read_only);
    assert_eq!(desktop_server.source, "desktop");
    assert_eq!(
        desktop_server.url.as_deref(),
        Some("https://desktop.example.invalid/mcp")
    );
    let legacy_server = view
        .candidate_servers
        .iter()
        .find(|server| server.name == "legacy")
        .expect("legacy server");
    assert!(legacy_server.read_only);
    assert!(legacy_server
        .command
        .as_deref()
        .is_some_and(|command| command.contains("--token <REDACTED>")));
    let serialized = serde_json::to_string(&view).expect("serialize view");
    let debug = format!("{view:?}");
    for text in [&serialized, &debug] {
        for forbidden in [
            desktop_user,
            desktop_query,
            command_secret,
            "desktop-account",
            "query-desktop-synthetic",
            "synthetic-command-secret",
        ] {
            assert!(!text.contains(forbidden), "leaked {forbidden}: {text}");
        }
    }

    assert_eq!(fs::read(&primary).expect("primary bytes"), before_primary);
    assert_eq!(
        fs::read(&desktop_path).expect("desktop bytes"),
        before_desktop
    );
    assert_eq!(fs::read(&web_path).expect("web bytes"), before_web);
    assert_eq!(fs::read(&legacy_path).expect("legacy bytes"), before_legacy);
}

#[test]
fn acp_write_preserves_primary_source_and_never_touches_candidates() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let journal = Arc::new(RecordingJournal::default());
    let (workspace, dsh_home) = write_workspace(home, Arc::new(FakeSecretStore::new()));
    let workspace = workspace.with_journal(journal.clone());
    let primary = workspace.primary_target();
    fs::create_dir_all(primary.parent().expect("primary parent")).expect("acp dir");
    let original = concat!(
        "# ACP patch header\r\n",
        "- id: keep-js\r\n",
        "  name: '@synthetic/plugin'\r\n",
        "  config:\r\n",
        "    resolver: !!js process.env.DISABLE === '1'\r\n",
        "\r\n",
        "\r\n",
    );
    fs::write(&primary, original).expect("primary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&primary, fs::Permissions::from_mode(0o640)).unwrap();
    }

    let desktop_dir = dsh_home.join("profiles").join("desktop");
    let web_dir = dsh_home.join("profiles").join("web");
    fs::create_dir_all(&desktop_dir).expect("desktop dir");
    fs::create_dir_all(&web_dir).expect("web dir");
    let desktop_path = desktop_dir.join("cordis.patch.yml");
    let web_path = web_dir.join("cordis.patch.yml");
    let legacy_path = dsh_home.join("mcp.json");
    fs::write(&desktop_path, "# desktop\r\n- id: mcp-desktop\r\n").expect("desktop");
    fs::write(&web_path, "# web\r\n- id: mcp-web\r\n").expect("web");
    fs::write(&legacy_path, "{\"mcpServers\":{}}\n").expect("legacy");
    let before_candidates = [
        fs::read(&desktop_path).unwrap(),
        fs::read(&web_path).unwrap(),
        fs::read(&legacy_path).unwrap(),
    ];

    let token = "synthetic-token-ep1";
    let mut profile = json!({
        "name": "hermes",
        "url": "https://hermes.example.invalid/mcp",
        "transport": "streamable-http",
        "auth_mode": "token",
        "auth_token": token
    });

    let dry = write_acp_profile_endpoint(&workspace, "hermes", &profile, true).expect("dry");
    assert_eq!(dry.status, "dry-run");
    assert!(dry.changed);
    assert!(dry.dry_run);
    assert!(dry.backup.is_none());
    assert!(dry.receipt.is_none());
    assert_eq!(dry.target, primary.to_string_lossy());
    assert_eq!(dry.endpoint_name, "hermes");
    assert_eq!(dry.credential_mode.as_deref(), Some("token"));
    assert_eq!(dry.credential_state, Some(SecretState::Present));
    assert_eq!(dry.candidates.len(), 3);
    assert!(dry.candidates.iter().all(|candidate| !candidate.writable));
    for text in [
        serde_json::to_string(&dry).expect("dry json"),
        format!("{dry:?}"),
    ] {
        assert!(!text.contains(token), "leaked token: {text}");
    }
    assert_eq!(fs::read_to_string(&primary).unwrap(), original);
    assert!(backup_paths(home).is_empty());
    assert!(journal.receipts.lock().unwrap().is_empty());

    let created =
        write_acp_profile_endpoint(&workspace, "hermes", &profile, false).expect("write primary");
    assert_eq!(created.status, "updated");
    assert!(created.changed);
    assert!(!created.dry_run);
    let backup = created.backup.as_ref().expect("backup");
    assert_eq!(fs::read_to_string(backup).expect("backup"), original);
    let written = fs::read_to_string(&primary).expect("written");
    assert_crlf_only(&written);
    assert!(written.starts_with(original));
    assert!(written.contains("- id: mcp-hermes\r\n"));
    assert!(written.contains("    serverName: hermes\r\n"));
    assert!(written.contains("    url: https://hermes.example.invalid/mcp\r\n"));
    assert!(written.contains("  name: '@synthetic/plugin'\r\n"));
    assert!(written.contains("    resolver: !!js process.env.DISABLE === '1'\r\n"));
    assert!(written.contains(&format!("Authorization: \"Bearer {token}\"\r\n")));
    for text in [
        serde_json::to_string(&created).expect("created json"),
        format!("{created:?}"),
    ] {
        assert!(!text.contains(token), "leaked token: {text}");
    }
    assert_eq!(journal.receipts.lock().unwrap().len(), 1);
    let receipt_json =
        serde_json::to_string(&journal.receipts.lock().unwrap()[0]).expect("receipt json");
    assert!(!receipt_json.contains(token));
    assert_eq!(
        created.receipt.as_ref().expect("receipt").status,
        ReceiptStatus::Succeeded
    );
    assert_eq!(
        created.receipt.as_ref().expect("receipt").targets,
        vec![primary.to_string_lossy().to_string()]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&primary).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(
            fs::metadata(backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(
        [
            fs::read(&desktop_path).unwrap(),
            fs::read(&web_path).unwrap(),
            fs::read(&legacy_path).unwrap(),
        ],
        before_candidates
    );

    profile["url"] = Value::String("https://hermes-v2.example.invalid/mcp".to_string());
    let updated =
        write_acp_profile_endpoint(&workspace, "hermes", &profile, false).expect("update primary");
    assert_eq!(updated.status, "updated");
    let updated_text = fs::read_to_string(&primary).expect("updated");
    assert_crlf_only(&updated_text);
    assert_eq!(updated_text.matches("- id: mcp-hermes\r\n").count(), 1);
    assert!(updated_text.contains("    url: https://hermes-v2.example.invalid/mcp\r\n"));
    assert!(!updated_text.contains("    url: https://hermes.example.invalid/mcp\r\n"));
    assert!(updated_text.contains("# ACP patch header\r\n"));
    assert!(updated_text.contains("    resolver: !!js process.env.DISABLE === '1'\r\n"));
    assert_eq!(
        [
            fs::read(&desktop_path).unwrap(),
            fs::read(&web_path).unwrap(),
            fs::read(&legacy_path).unwrap(),
        ],
        before_candidates
    );

    let backup_count = backup_paths(home).len();
    let unchanged =
        write_acp_profile_endpoint(&workspace, "hermes", &profile, false).expect("unchanged");
    assert_eq!(unchanged.status, "unchanged");
    assert!(!unchanged.changed);
    assert!(unchanged.backup.is_none());
    assert_eq!(backup_paths(home).len(), backup_count);
    assert_eq!(journal.receipts.lock().unwrap().len(), 2);

    let view = workspace.view().expect("view");
    let hermes = view
        .primary_servers
        .iter()
        .find(|server| server.name == "hermes")
        .expect("hermes view");
    assert!(!hermes.read_only);
    assert_eq!(
        hermes.url.as_deref(),
        Some("https://hermes-v2.example.invalid/mcp")
    );
    let config = json!({
        "profiles": {
            "hermes": profile.clone()
        }
    });
    let via_library = write_acp_endpoint(&workspace, &config, "hermes", true).expect("library dry");
    assert_eq!(via_library.status, "unchanged");
    assert_eq!(via_library.target, primary.to_string_lossy());
}

#[test]
fn acp_dry_run_creates_nothing_and_new_primary_is_private() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let dsh_home = home.join(".dsh");
    let workspace = DshAcpWorkspace::new(
        &dsh_home,
        policy_for(home),
        Arc::new(FakeSecretStore::new()),
    );
    let profile = json!({
        "name": "hermes",
        "url": "https://hermes.example.invalid/mcp"
    });
    let dry = write_acp_profile_endpoint(&workspace, "hermes", &profile, true).expect("dry run");
    assert_eq!(dry.status, "dry-run");
    assert!(dry.candidates.is_empty());
    assert!(!dsh_home.exists());

    let created =
        write_acp_profile_endpoint(&workspace, "hermes", &profile, false).expect("create");
    assert_eq!(created.status, "created");
    assert!(created.backup.is_none());
    assert!(created.changed);
    let primary = workspace.primary_target();
    assert!(primary.is_file());
    assert_eq!(
        primary,
        dsh_home
            .join("profiles")
            .join("acp")
            .join("cordis.patch.yml")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&primary).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let parsed = parse_yaml_document(&fs::read_to_string(&primary).unwrap()).expect("parse");
    assert_eq!(
        parsed[0]["config"]["serverName"],
        Value::String("hermes".to_string())
    );
    assert_eq!(
        parsed[0]["config"]["url"],
        Value::String("https://hermes.example.invalid/mcp".to_string())
    );
}

#[test]
fn acp_write_rejects_invalid_or_unsafe_targets_without_changes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let (workspace, dsh_home) = write_workspace(home, Arc::new(FakeSecretStore::new()));
    let primary = workspace.primary_target();
    fs::create_dir_all(primary.parent().expect("acp parent")).expect("acp dir");
    let invalid = "- id: [unclosed\n";
    fs::write(&primary, invalid).expect("invalid primary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&primary, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let profile = json!({
        "name": "hermes",
        "url": "https://hermes.example.invalid/mcp",
        "auth_mode": "token",
        "auth_token": "synthetic-token-ep1"
    });
    let error = write_acp_profile_endpoint(&workspace, "hermes", &profile, false)
        .expect_err("invalid primary");
    assert!(!error.message.contains("synthetic-token-ep1"));
    assert_eq!(fs::read_to_string(&primary).unwrap(), invalid);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&primary).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
    assert!(backup_paths(home).is_empty());

    let other_root = tempfile::tempdir().expect("other root");
    let restricted = DshAcpWorkspace::new(
        &dsh_home,
        policy_for(other_root.path()),
        Arc::new(FakeSecretStore::new()),
    );
    let restricted_error = write_acp_profile_endpoint(&restricted, "hermes", &profile, false)
        .expect_err("out of policy root");
    assert!(matches!(
        restricted_error.code,
        sms_contracts::ErrorCode::BlockedPolicy
    ));
    assert_eq!(fs::read_to_string(&primary).unwrap(), invalid);

    let blocked_temp = tempfile::tempdir().expect("blocked tempdir");
    let blocked_home = blocked_temp.path();
    let blocked_dsh = blocked_home.join(".dsh");
    fs::create_dir_all(&blocked_dsh).expect("blocked dsh");
    let blocking_file = blocked_dsh.join("profiles");
    fs::write(&blocking_file, b"not a directory\n").expect("blocking file");
    let blocked = DshAcpWorkspace::new(
        &blocked_dsh,
        policy_for(blocked_home),
        Arc::new(FakeSecretStore::new()),
    );
    let blocked_error = write_acp_profile_endpoint(&blocked, "hermes", &profile, false)
        .expect_err("parent creation failure");
    assert!(!blocked_error.message.is_empty());
    assert_eq!(
        fs::read(&blocking_file).expect("blocking bytes"),
        b"not a directory\n"
    );
    assert!(!blocked_dsh.join("profiles").join("acp").exists());
    assert!(backup_paths(blocked_home).is_empty());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        fs::remove_file(&primary).expect("remove invalid primary");
        let outside = home.join("outside.yml");
        let outside_bytes = b"# outside\r\n- id: keep\r\n";
        fs::write(&outside, outside_bytes).expect("outside");
        symlink(&outside, &primary).expect("symlink primary");
        let error = write_acp_profile_endpoint(&workspace, "hermes", &profile, false)
            .expect_err("symlink primary");
        assert!(matches!(
            error.code,
            sms_contracts::ErrorCode::BlockedPolicy
        ));
        assert_eq!(fs::read(&outside).expect("outside bytes"), outside_bytes);
        assert!(fs::symlink_metadata(&primary)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(backup_paths(home).is_empty());
    }
}

#[test]
fn acp_credentials_resolve_through_secret_store_and_never_leak() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let spy = Arc::new(SpySecretStore::default());
    let (workspace, _) = write_workspace(home, spy.clone());
    let service = "synthetic-acp-service";
    let account = "synthetic-acp-account";
    let secret = "synthetic-command-secret";
    spy.seed(SecretKey::new(service, account), secret);
    let keychain_profile = json!({
        "name": "hermes",
        "url": "https://hermes.example.invalid/mcp",
        "auth_mode": "keychain",
        "auth_keychain": service,
        "auth_keychain_account": account
    });

    let dry = write_acp_profile_endpoint(&workspace, "hermes", &keychain_profile, true)
        .expect("keychain dry");
    assert_eq!(dry.credential_mode.as_deref(), Some("keychain"));
    assert_eq!(dry.credential_state, Some(SecretState::Present));
    assert!(spy.gets.load(Ordering::SeqCst) >= 1);
    for text in [
        serde_json::to_string(&dry).expect("dry json"),
        format!("{dry:?}"),
    ] {
        assert!(!text.contains(secret));
        assert!(!text.contains(service));
    }

    let stored = write_acp_profile_endpoint(&workspace, "hermes", &keychain_profile, false)
        .expect("keychain write");
    assert_eq!(stored.credential_state, Some(SecretState::Present));
    let primary_text = fs::read_to_string(workspace.primary_target()).expect("primary");
    assert!(primary_text.contains("Bearer ${env.HERMES_MCP_TOKEN}"));
    assert!(!primary_text.contains(secret));
    assert!(!primary_text.contains(service));
    assert!(!serde_json::to_string(&stored).unwrap().contains(secret));

    let file_path = home.join("synthetic-acp-token");
    let file_secret = "synthetic-token-ep1";
    SecretFileStore::new(&file_path)
        .set(
            &SecretKey::new("endpoint-file", "credential"),
            SecretValue::from_utf8(file_secret),
        )
        .expect("seed credential file");
    let file_profile = json!({
        "name": "hermes",
        "url": "https://hermes-file.example.invalid/mcp",
        "auth_mode": "file",
        "auth_file": file_path
    });
    let file_dry =
        write_acp_profile_endpoint(&workspace, "hermes", &file_profile, true).expect("file dry");
    assert_eq!(file_dry.credential_state, Some(SecretState::Present));
    let file_stored =
        write_acp_profile_endpoint(&workspace, "hermes", &file_profile, false).expect("file write");
    let file_primary = fs::read_to_string(workspace.primary_target()).expect("file primary");
    assert!(file_primary.contains("Bearer ${env.HERMES_MCP_TOKEN}"));
    assert!(!file_primary.contains(file_secret));
    assert!(!serde_json::to_string(&file_stored)
        .unwrap()
        .contains(file_secret));

    let missing_profile = json!({
        "name": "hermes",
        "url": "https://hermes-missing.example.invalid/mcp",
        "auth_mode": "keychain",
        "auth_keychain": "missing-synthetic-service"
    });
    let missing = write_acp_profile_endpoint(&workspace, "hermes", &missing_profile, true)
        .expect("missing credential dry");
    assert_eq!(missing.credential_state, Some(SecretState::Missing));
    assert!(!serde_json::to_string(&missing).unwrap().contains(secret));

    spy.fail_with(Some(SecretState::AccessDenied));
    let denied = write_acp_profile_endpoint(&workspace, "hermes", &keychain_profile, true)
        .expect("denied credential dry");
    assert_eq!(denied.credential_state, Some(SecretState::AccessDenied));
    assert!(!serde_json::to_string(&denied).unwrap().contains(secret));
    assert!(!format!("{denied:?}").contains(secret));
    spy.fail_with(None);
}
