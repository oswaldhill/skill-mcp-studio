//! DSH ACP profile integration.
//!
//! `~/.dsh/profiles/acp/cordis.patch.yml` is the single writable target.
//! Every other DSH profile patch and the legacy `~/.dsh/mcp.json` are
//! read-only discovery candidates. Credentials are resolved only through
//! `SecretStore` (or the process environment for `env` references); secret
//! values never enter results, logs or errors.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sms_contracts::{
    AppError, ErrorCode, OperationReceipt, OperationTargetReceipt, ReceiptStatus, SecretState,
    Sensitivity, VerificationState,
};
use sms_foundation::paths::AppPaths;
use sms_foundation::{PathPolicy, SecretStore};
use uuid::Uuid;

use crate::checker::load_servers_from_text;
use crate::credentials::{resolve_auth, resolve_auth_fields};
use crate::endpoint_library::load_profile;
use crate::render::{render_mcp_entry, semantic_patch_matches, ConfigFormat, EntrySpec};
use crate::{
    invalid_argument, sanitize_command, sanitize_url, validate_write_target_for_dry_run,
    write_config_text, WriteModePolicy,
};

pub const ACP_PRIMARY_RELATIVE: &str = "profiles/acp/cordis.patch.yml";
pub const ACP_PRIMARY_DISPLAY: &str = "~/.dsh/profiles/acp/cordis.patch.yml";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpCandidate {
    pub profile: String,
    pub path: String,
    pub format: String,
    pub exists: bool,
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpServerView {
    pub name: String,
    pub transport: String,
    pub url: Option<String>,
    pub command: Option<String>,
    pub source: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpView {
    pub primary_target: String,
    pub primary_exists: bool,
    pub candidates: Vec<AcpCandidate>,
    pub primary_servers: Vec<AcpServerView>,
    pub candidate_servers: Vec<AcpServerView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpWriteResult {
    pub target: String,
    pub endpoint_name: String,
    pub status: String,
    pub changed: bool,
    pub dry_run: bool,
    pub backup: Option<String>,
    pub message: String,
    pub candidates: Vec<AcpCandidate>,
    #[serde(default)]
    pub credential_mode: Option<String>,
    #[serde(default)]
    pub credential_state: Option<SecretState>,
    #[serde(default)]
    pub receipt: Option<OperationReceipt>,
}

#[derive(Clone)]
pub struct DshAcpWorkspace {
    dsh_home: PathBuf,
    policy: PathPolicy,
    secrets: Arc<dyn SecretStore>,
    journal: Option<Arc<dyn sms_contracts::OperationJournal>>,
}

impl DshAcpWorkspace {
    pub fn new(
        dsh_home: impl Into<PathBuf>,
        policy: PathPolicy,
        secrets: Arc<dyn SecretStore>,
    ) -> Self {
        Self {
            dsh_home: dsh_home.into(),
            policy,
            secrets,
            journal: None,
        }
    }

    pub fn from_paths(paths: &AppPaths, policy: PathPolicy, secrets: Arc<dyn SecretStore>) -> Self {
        Self::new(paths.user_home().join(".dsh"), policy, secrets)
    }

    pub fn from_runtime(runtime: &crate::McpRuntime) -> Self {
        Self {
            dsh_home: runtime.paths.user_home().join(".dsh"),
            policy: runtime.policy.clone(),
            secrets: runtime.secrets.clone(),
            journal: runtime.journal.clone(),
        }
    }

    pub fn with_journal(mut self, journal: Arc<dyn sms_contracts::OperationJournal>) -> Self {
        self.journal = Some(journal);
        self
    }

    pub fn dsh_home(&self) -> &Path {
        &self.dsh_home
    }

    pub fn primary_target(&self) -> PathBuf {
        self.dsh_home.join(ACP_PRIMARY_RELATIVE)
    }

    pub fn candidates(&self) -> Vec<AcpCandidate> {
        read_only_candidates_in(&self.dsh_home)
    }

    pub fn view(&self) -> Result<AcpView, AppError> {
        let primary = self.primary_target();
        let primary_exists = match fs::symlink_metadata(&primary) {
            Ok(metadata) if metadata.file_type().is_symlink() || metadata.file_type().is_dir() => {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "ACP primary target must be a regular file",
                ));
            }
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    "cannot inspect ACP primary target",
                ));
            }
        };
        let primary_servers = if primary_exists {
            read_server_views(&primary, "acp", false, "cordis_yaml")?
        } else {
            Vec::new()
        };
        let candidates = self.candidates();
        let mut candidate_servers = Vec::new();
        for candidate in &candidates {
            let source = candidate.profile.clone();
            if let Ok(servers) =
                read_server_views(Path::new(&candidate.path), &source, true, &candidate.format)
            {
                candidate_servers.extend(servers);
            }
        }
        Ok(AcpView {
            primary_target: primary.to_string_lossy().to_string(),
            primary_exists,
            candidates,
            primary_servers,
            candidate_servers,
        })
    }
}

fn regular_file_exists(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| !metadata.file_type().is_symlink() && metadata.is_file())
        .unwrap_or(false)
}

fn read_only_candidates_in(dsh_home: &Path) -> Vec<AcpCandidate> {
    let mut candidates = Vec::new();
    let profiles_dir = dsh_home.join("profiles");
    if fs::symlink_metadata(&profiles_dir)
        .map(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
        .unwrap_or(false)
    {
        if let Ok(entries) = fs::read_dir(&profiles_dir) {
            let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let file_name = entry.file_name();
                let Some(profile) = file_name.to_str() else {
                    continue;
                };
                if profile == "acp" {
                    continue;
                }
                let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    continue;
                }
                let patch = entry.path().join("cordis.patch.yml");
                if regular_file_exists(&patch) {
                    candidates.push(AcpCandidate {
                        profile: profile.to_string(),
                        path: patch.to_string_lossy().to_string(),
                        format: "cordis_yaml".to_string(),
                        exists: true,
                        writable: false,
                    });
                }
            }
        }
    }
    let legacy = dsh_home.join("mcp.json");
    if regular_file_exists(&legacy) {
        candidates.push(AcpCandidate {
            profile: "mcp".to_string(),
            path: legacy.to_string_lossy().to_string(),
            format: "json".to_string(),
            exists: true,
            writable: false,
        });
    }
    candidates
}

pub fn acp_primary_target(paths: &AppPaths) -> PathBuf {
    paths.user_home().join(".dsh").join(ACP_PRIMARY_RELATIVE)
}

pub fn acp_read_only_candidates(paths: &AppPaths) -> Vec<AcpCandidate> {
    read_only_candidates_in(&paths.user_home().join(".dsh"))
}

pub fn dsh_tool_descriptor() -> Value {
    json!({
        "name": "DeepSeek Harness",
        "type": "AI Agent",
        "aliases": ["dsh", "DSH", "deepseek-dsh", "dsh-web", "deepseek-harness", "deepseek"],
        "config_path": ACP_PRIMARY_DISPLAY,
        "format": "cordis_yaml",
        "mcp_key_path": ["hermes"],
        "config_candidates": [
            {
                "path": "~/.dsh/profiles/desktop/cordis.patch.yml",
                "format": "cordis_yaml",
                "key_path": ["hermes"]
            },
            {
                "path": "~/.dsh/profiles/web/cordis.patch.yml",
                "format": "cordis_yaml",
                "key_path": ["hermes"]
            },
            {
                "path": "~/.dsh/mcp.json",
                "format": "json",
                "key_path": ["mcpServers"]
            }
        ],
        "fix_supported": true
    })
}

pub fn dsh_tool_descriptor_for_home(home_root: &Path) -> Value {
    let dsh = home_root.join(".dsh");
    let primary = dsh.join(ACP_PRIMARY_RELATIVE);
    let display = |path: PathBuf| path.to_string_lossy().to_string();
    json!({
        "name": "DeepSeek Harness",
        "type": "AI Agent",
        "aliases": ["dsh", "DSH", "deepseek-dsh", "dsh-web", "deepseek-harness", "deepseek"],
        "config_path": display(primary),
        "format": "cordis_yaml",
        "mcp_key_path": ["hermes"],
        "config_candidates": [
            {
                "path": display(dsh.join("profiles/desktop/cordis.patch.yml")),
                "format": "cordis_yaml",
                "key_path": ["hermes"]
            },
            {
                "path": display(dsh.join("profiles/web/cordis.patch.yml")),
                "format": "cordis_yaml",
                "key_path": ["hermes"]
            },
            {
                "path": display(dsh.join("mcp.json")),
                "format": "json",
                "key_path": ["mcpServers"]
            }
        ],
        "fix_supported": true
    })
}

fn sanitize_optional_url(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim).filter(|raw| !raw.is_empty()).map(|raw| {
        let cleaned = sanitize_url(raw);
        if cleaned == "<invalid-url>" {
            "<invalid-url>".to_string()
        } else {
            cleaned
        }
    })
}

fn read_server_views(
    path: &Path,
    source: &str,
    read_only: bool,
    format: &str,
) -> Result<Vec<AcpServerView>, AppError> {
    let text = fs::read_to_string(path)
        .map_err(|_| AppError::new(ErrorCode::ConfigError, "cannot read DSH ACP configuration"))?;
    let key_path = if format == "json" {
        vec!["mcpServers".to_string()]
    } else {
        vec!["hermes".to_string()]
    };
    let servers = load_servers_from_text(&text, format, &key_path)?;
    Ok(servers
        .into_iter()
        .filter(|(_, entry)| entry.is_object())
        .map(|(name, entry)| {
            let transport = entry
                .get("transport")
                .and_then(Value::as_str)
                .unwrap_or_else(|| {
                    if entry.get("command").and_then(Value::as_str).is_some() {
                        "stdio"
                    } else {
                        "streamable-http"
                    }
                })
                .to_string();
            AcpServerView {
                name,
                transport,
                url: sanitize_optional_url(entry.get("url").and_then(Value::as_str)),
                command: entry
                    .get("command")
                    .and_then(Value::as_str)
                    .map(sanitize_command)
                    .filter(|command| !command.is_empty()),
                source: source.to_string(),
                read_only,
            }
        })
        .collect())
}

fn check_primary_write_path(workspace: &DshAcpWorkspace, target: &Path) -> Result<(), AppError> {
    let expected_suffix = Path::new(ACP_PRIMARY_RELATIVE);
    if !target.ends_with(expected_suffix) {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH ACP writes are restricted to profiles/acp/cordis.patch.yml",
        ));
    }
    if let Ok(metadata) = fs::symlink_metadata(target) {
        if metadata.file_type().is_symlink() || metadata.file_type().is_dir() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "ACP primary target must be a regular file",
            ));
        }
    }
    if let Some(parent) = target.parent() {
        workspace.policy.roots().ensure_contains(parent)?;
        if parent.exists() {
            workspace.policy.validate(target)?;
        }
    }
    Ok(())
}

fn credential_state_for(profile: &Value, workspace: &DshAcpWorkspace) -> SecretState {
    resolve_auth(profile, workspace.secrets.as_ref()).state
}

pub fn write_acp_profile_endpoint(
    workspace: &DshAcpWorkspace,
    endpoint_key: &str,
    profile: &Value,
    dry_run: bool,
) -> Result<AcpWriteResult, AppError> {
    let key = endpoint_key.trim();
    if key.is_empty() {
        return Err(invalid_argument("endpoint key must not be empty"));
    }
    let mut profile = profile.clone();
    if let Some(object) = profile.as_object_mut() {
        object
            .entry("key".to_string())
            .or_insert_with(|| Value::String(key.to_string()));
        object
            .entry("name".to_string())
            .or_insert_with(|| Value::String(key.to_string()));
    }
    let target = workspace.primary_target();
    check_primary_write_path(workspace, &target)?;
    let target_string = target.to_string_lossy().to_string();
    let candidates = workspace.candidates();

    let mut spec = EntrySpec::from_profile(key, &profile);
    spec.key_path = vec!["hermes".to_string()];
    spec.root_env_style = None;
    spec.entry_type = None;
    spec.auth = resolve_auth_fields(&profile);
    spec.derived_env_var = crate::credentials::derive_env_name(&profile);
    spec.auth.template_var = spec.derived_env_var.clone();
    let credential_mode = Some(spec.auth.mode.clone());
    let credential_state = Some(credential_state_for(&profile, workspace));

    let existed = target.is_file();
    let original = if existed {
        fs::read_to_string(&target).map_err(|_| {
            AppError::new(
                ErrorCode::ConfigError,
                "cannot read ACP primary configuration",
            )
        })?
    } else {
        String::new()
    };
    if !original.trim().is_empty() {
        sms_config::validate_config_text("cordis_yaml", &original).map_err(|_| {
            AppError::new(
                ErrorCode::ConfigError,
                "ACP primary configuration failed YAML validation",
            )
        })?;
    }

    let rendered = render_mcp_entry(ConfigFormat::CordisYaml, &spec.key_path, &spec, &original)?;
    if rendered == original {
        return Ok(AcpWriteResult {
            target: target_string,
            endpoint_name: spec.name,
            status: "unchanged".to_string(),
            changed: false,
            dry_run,
            backup: None,
            message: "ACP 主目标已包含目标端点".to_string(),
            candidates,
            credential_mode,
            credential_state,
            receipt: None,
        });
    }
    if dry_run {
        validate_write_target_for_dry_run(&workspace.policy, &target)?;
        return Ok(AcpWriteResult {
            target: target_string,
            endpoint_name: spec.name,
            status: "dry-run".to_string(),
            changed: true,
            dry_run: true,
            backup: None,
            message: "dry-run: ACP 主目标未修改".to_string(),
            candidates,
            credential_mode,
            credential_state,
            receipt: None,
        });
    }

    let semantic_spec = spec.clone();
    let semantic_key_path = spec.key_path.clone();
    let outcome = write_config_text(
        &workspace.policy,
        &target,
        rendered.as_bytes(),
        WriteModePolicy::PreserveExistingOrSecretNew,
        "cordis_yaml",
        move |written| {
            sms_config::validate_config_text("cordis_yaml", written)?;
            if !semantic_patch_matches(
                ConfigFormat::CordisYaml,
                &semantic_key_path,
                written,
                &semantic_spec,
            )? {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "ACP primary configuration semantic validation failed",
                ));
            }
            Ok(())
        },
    )?;

    let mut receipt = OperationReceipt {
        action: "dsh.acp.write_endpoint".to_string(),
        backup: outcome.backup.clone(),
        changed: vec![spec.name.clone()],
        id: Uuid::new_v4().to_string(),
        items: vec![OperationTargetReceipt {
            backup: outcome.backup.clone(),
            changed: true,
            error: None,
            recovery: None,
            status: ReceiptStatus::Succeeded,
            target: target_string.clone(),
            verification: VerificationState::Verified,
        }],
        occurred_at: Utc::now(),
        recovery: None,
        sensitivity: Sensitivity::Secret,
        status: ReceiptStatus::Succeeded,
        targets: vec![target_string.clone()],
        verification: VerificationState::Verified,
    };
    if let Some(journal) = &workspace.journal {
        journal.append(&mut receipt)?;
    }

    Ok(AcpWriteResult {
        target: target_string,
        endpoint_name: spec.name,
        status: if existed { "updated" } else { "created" }.to_string(),
        changed: true,
        dry_run: false,
        backup: outcome.backup.map(|record| record.path),
        message: "ACP 主目标已写入并通过解析校验（只读候选未修改）".to_string(),
        candidates,
        credential_mode,
        credential_state,
        receipt: Some(receipt),
    })
}

/// Write one endpoint from the endpoint library into the fixed DSH ACP target.
pub fn write_acp_endpoint(
    workspace: &DshAcpWorkspace,
    config: &Value,
    endpoint_key: &str,
    dry_run: bool,
) -> Result<AcpWriteResult, AppError> {
    let key = endpoint_key.trim();
    let (resolved_key, profile) =
        load_profile(config, if key.is_empty() { None } else { Some(key) })?;
    write_acp_profile_endpoint(workspace, &resolved_key, &profile, dry_run)
}
