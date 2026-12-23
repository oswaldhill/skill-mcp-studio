use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{sha256_bytes, AtomicFileStore, AtomicWriteOptions, FileMode};

use crate::config_store::{atomic_write_yaml, config_error, load_yaml_value, yaml_file_mode};
use crate::overlays;
use crate::registry::{
    builtin_registry, expand_registry_path, normalized_name, InstallEvidence, RegistryPlatform,
    ToolRegistryEntry,
};
use crate::yaml_doc::{
    emit_yaml_deterministic, parse_yaml_tolerant, validate_yaml, YamlSpanDocument,
};

const EMBEDDED_DEFAULT_CONFIG: &str = include_str!("../../../config.default.yaml");
const DEFAULT_BACKUP_SUFFIX: &str = ".bak";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredClientInput {
    pub name: String,
    pub skills_path: Option<String>,
    pub client_type: Option<String>,
    pub config_path: Option<String>,
    pub mcp_format: Option<String>,
    pub mcp_key_path: Vec<String>,
    pub mcp_attach: Vec<String>,
    pub install: Option<InstallEvidence>,
    pub aliases: Vec<String>,
    pub scan_dir: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateDiscoveredClientInput {
    pub name: String,
    pub app_bundles: Option<Vec<String>>,
    pub commands: Option<Vec<String>>,
    pub config_paths: Option<Vec<String>>,
    pub skills_paths: Option<Vec<String>>,
    pub mcp_config_path: Option<String>,
    pub scan_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootstrapWriteResult {
    pub status: String,
    pub message: String,
    pub path: String,
    pub backup: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultConfigSeedResult {
    pub path: PathBuf,
    pub deployed: bool,
    pub would_deploy: bool,
    pub source: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedClientItem {
    pub name: String,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedDefaultClientsResult {
    pub status: String,
    pub added: usize,
    pub unchanged: usize,
    pub tombstoned: usize,
    pub total: usize,
    pub results: Vec<SeedClientItem>,
    pub default_config: DefaultConfigSeedResult,
    pub path: PathBuf,
    pub backup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallDetection {
    pub installed: bool,
    pub install_state: String,
    pub app_paths: Vec<String>,
    pub cli_paths: Vec<String>,
    pub config_paths: Vec<String>,
}

impl Default for InstallDetection {
    fn default() -> Self {
        Self {
            installed: false,
            install_state: "none".to_string(),
            app_paths: Vec::new(),
            cli_paths: Vec::new(),
            config_paths: Vec::new(),
        }
    }
}

pub trait InstallDetector: Send + Sync {
    fn detect(&self, tool: &serde_json::Value) -> InstallDetection;
}

#[derive(Debug, Clone)]
pub struct FilesystemInstallDetector {
    home_root: PathBuf,
    search_path: Vec<PathBuf>,
}

impl FilesystemInstallDetector {
    pub fn new(home_root: PathBuf, search_path: Vec<PathBuf>) -> Self {
        Self {
            home_root,
            search_path,
        }
    }

    pub fn from_paths(paths: &AppPaths) -> Self {
        let search_path = std::env::var_os("PATH")
            .map(split_path_env)
            .unwrap_or_default();
        Self::new(paths.user_home().to_path_buf(), search_path)
    }

    fn app_paths(&self, tool: &serde_json::Value) -> Vec<String> {
        string_list(tool, "app_bundles")
            .into_iter()
            .map(|raw| expand_registry_path(&raw, &self.home_root))
            .filter(|path| path.exists())
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    }

    fn cli_paths(&self, tool: &serde_json::Value) -> Vec<String> {
        let mut found = Vec::new();
        for command in string_list(tool, "commands") {
            let command_path = Path::new(&command);
            if command_path.components().count() > 1 {
                let expanded = expand_registry_path(&command, &self.home_root);
                if expanded.is_file() && is_executable(&expanded) {
                    found.push(expanded.to_string_lossy().into_owned());
                }
                continue;
            }
            for directory in &self.search_path {
                for suffix in executable_suffixes() {
                    let candidate = directory.join(format!("{command}{suffix}"));
                    if candidate.is_file() && is_executable(&candidate) {
                        found.push(candidate.to_string_lossy().into_owned());
                        break;
                    }
                }
            }
        }
        found.sort();
        found.dedup();
        found
    }

    fn config_paths(&self, tool: &serde_json::Value) -> Vec<String> {
        let mut candidates = string_list(tool, "config_paths");
        if let Some(path) = tool.get("config_path").and_then(serde_json::Value::as_str) {
            if !path.trim().is_empty() {
                candidates.push(path.to_string());
            }
        }
        let mut found = Vec::new();
        for raw in candidates {
            let expanded = expand_registry_path(&raw, &self.home_root);
            if expanded.is_file() {
                let text = expanded.to_string_lossy().into_owned();
                if !found.contains(&text) {
                    found.push(text);
                }
            }
        }
        found
    }
}

impl InstallDetector for FilesystemInstallDetector {
    fn detect(&self, tool: &serde_json::Value) -> InstallDetection {
        let app_paths = self.app_paths(tool);
        let cli_paths = self.cli_paths(tool);
        let config_paths = self.config_paths(tool);
        let install_state = if !app_paths.is_empty() || !cli_paths.is_empty() {
            "installed"
        } else if !config_paths.is_empty() {
            "config_only"
        } else {
            "none"
        };
        InstallDetection {
            installed: install_state == "installed",
            install_state: install_state.to_string(),
            app_paths,
            cli_paths,
            config_paths,
        }
    }
}

fn split_path_env(value: OsString) -> Vec<PathBuf> {
    std::env::split_paths(&value).collect()
}

fn executable_suffixes() -> &'static [&'static str] {
    if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    }
}

#[cfg(windows)]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(not(windows))]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn string_list(tool: &serde_json::Value, field: &str) -> Vec<String> {
    let source = tool.get(field).or_else(|| {
        tool.get("install")
            .and_then(serde_json::Value::as_object)
            .and_then(|install| install.get(field))
    });
    match source {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(serde_json::Value::String(value)) => {
            if value.trim().is_empty() {
                Vec::new()
            } else {
                vec![value.clone()]
            }
        }
        _ => Vec::new(),
    }
}

pub fn load_discovered(paths: &AppPaths) -> Result<Vec<serde_json::Value>, AppError> {
    let path = paths.discovered_tools_path();
    match fs::read_to_string(&path) {
        Ok(raw) => {
            let value = parse_yaml_tolerant(&raw)?;
            match value {
                serde_json::Value::Null => Ok(Vec::new()),
                serde_json::Value::Array(items) => Ok(items),
                _ => Err(config_error("discovered_tools.yaml root must be a list")),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(config_error(format!(
            "cannot read discovered tools: {error}"
        ))),
    }
}

pub fn save_discovered(
    paths: &AppPaths,
    entries: &[serde_json::Value],
    dry_run: bool,
    backup: bool,
) -> Result<BootstrapWriteResult, AppError> {
    let path = paths.discovered_tools_path();
    let rendered = emit_yaml_deterministic(&serde_json::Value::Array(entries.to_vec()))?;
    if dry_run {
        return Ok(BootstrapWriteResult {
            status: "dry-run".to_string(),
            message: rendered,
            path: path.to_string_lossy().into_owned(),
            backup: None,
            dry_run: true,
        });
    }
    let write = atomic_write_yaml(
        &path,
        rendered.as_bytes(),
        yaml_file_mode(&path, 0o644),
        backup,
    )?;
    Ok(BootstrapWriteResult {
        status: "ok".to_string(),
        message: "saved discovered tools".to_string(),
        path: path.to_string_lossy().into_owned(),
        backup: write.backup,
        dry_run: false,
    })
}

pub fn discover_default_config_source(paths: &AppPaths) -> (String, Vec<u8>) {
    let candidates = [
        paths.resource_dir().join("config.default.yaml"),
        paths
            .resource_dir()
            .parent()
            .map(|parent| parent.join("config.default.yaml"))
            .unwrap_or_default(),
    ];
    for candidate in candidates {
        if candidate.is_file() {
            if let Ok(bytes) = fs::read(&candidate) {
                return (candidate.to_string_lossy().into_owned(), bytes);
            }
        }
    }
    (
        "embedded:config.default.yaml".to_string(),
        EMBEDDED_DEFAULT_CONFIG.as_bytes().to_vec(),
    )
}

pub fn seed_default_config(
    paths: &AppPaths,
    dry_run: bool,
) -> Result<DefaultConfigSeedResult, AppError> {
    let target = paths.config_path();
    let (source, bytes) = discover_default_config_source(paths);
    let text = String::from_utf8(bytes.clone())
        .map_err(|_| config_error("default config is not valid UTF-8"))?;
    validate_yaml(&text)?;
    let sha256 = sha256_bytes(&bytes);
    if target.is_file() {
        return Ok(DefaultConfigSeedResult {
            path: target,
            deployed: false,
            would_deploy: false,
            source,
            sha256,
        });
    }
    if dry_run {
        return Ok(DefaultConfigSeedResult {
            path: target,
            deployed: false,
            would_deploy: true,
            source,
            sha256,
        });
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| config_error(format!("cannot create config directory: {error}")))?;
    }
    AtomicFileStore::always().atomic_write_with_options(
        &target,
        &bytes,
        FileMode::Exact(0o644),
        AtomicWriteOptions { backup: false },
    )?;
    Ok(DefaultConfigSeedResult {
        path: target,
        deployed: true,
        would_deploy: true,
        source,
        sha256,
    })
}

pub fn load_state(paths: &AppPaths) -> Result<serde_json::Value, AppError> {
    let value = load_yaml_value(&paths.state_path())?;
    if value.is_object() || value.is_null() {
        Ok(if value.is_null() {
            serde_json::Value::Object(serde_json::Map::new())
        } else {
            value
        })
    } else {
        Err(config_error("state.yaml root must be a mapping"))
    }
}

pub fn save_state(
    paths: &AppPaths,
    state: &serde_json::Value,
    dry_run: bool,
) -> Result<Option<String>, AppError> {
    let path = paths.state_path();
    let rendered = emit_yaml_deterministic(state)?;
    if dry_run {
        return Ok(None);
    }
    let write = atomic_write_yaml(
        &path,
        rendered.as_bytes(),
        yaml_file_mode(&path, 0o644),
        true,
    )?;
    Ok(write.backup)
}

pub fn deleted_default_clients(paths: &AppPaths) -> Result<BTreeSet<String>, AppError> {
    let state = load_state(paths)?;
    let names = state
        .get("deleted_default_clients")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(normalized_name)
                .filter(|name| !name.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(names)
}

fn update_default_tombstone(
    paths: &AppPaths,
    canonical_name: &str,
    deleted: bool,
    dry_run: bool,
) -> Result<bool, AppError> {
    let Ok(registry) = builtin_registry(current_registry_platform()) else {
        return Ok(false);
    };
    let Some(entry) = registry
        .iter()
        .find(|entry| normalized_name(&entry.name) == normalized_name(canonical_name))
    else {
        return Ok(false);
    };
    let mut state = load_state(paths)?;
    let mut tombstones = deleted_default_clients(paths)?;
    let key = normalized_name(&entry.name);
    let changed = if deleted {
        tombstones.insert(key.clone())
    } else {
        tombstones.remove(&key)
    };
    if !changed {
        return Ok(false);
    }
    let values: Vec<serde_json::Value> = tombstones
        .into_iter()
        .map(serde_json::Value::String)
        .collect();
    let object = state
        .as_object_mut()
        .ok_or_else(|| config_error("state.yaml root must be a mapping"))?;
    object.insert(
        "deleted_default_clients".to_string(),
        serde_json::Value::Array(values),
    );
    save_state(paths, &state, dry_run)?;
    Ok(true)
}

fn current_registry_platform() -> RegistryPlatform {
    if cfg!(target_os = "windows") {
        RegistryPlatform::Windows
    } else if cfg!(target_os = "macos") {
        RegistryPlatform::MacOs
    } else {
        RegistryPlatform::Linux
    }
}

fn entry_from_registry(entry: &ToolRegistryEntry) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    object.insert(
        "name".to_string(),
        serde_json::Value::String(entry.name.clone()),
    );
    object.insert(
        "type".to_string(),
        serde_json::Value::String(entry.client_type.clone()),
    );
    object.insert(
        "backup_suffix".to_string(),
        serde_json::Value::String(DEFAULT_BACKUP_SUFFIX.to_string()),
    );
    object.insert(
        "auto_discovered".to_string(),
        serde_json::Value::Bool(false),
    );
    if !entry.skills_paths.is_empty() {
        object.insert(
            "skills_paths".to_string(),
            serde_json::Value::Array(
                entry
                    .skills_paths
                    .iter()
                    .map(|value| serde_json::Value::String(value.clone()))
                    .collect(),
            ),
        );
    }
    if let Some(config_path) = &entry.config_path {
        object.insert(
            "config_path".to_string(),
            serde_json::Value::String(config_path.clone()),
        );
    }
    if let Some(format) = &entry.format {
        object.insert(
            "format".to_string(),
            serde_json::Value::String(format.clone()),
        );
    }
    if let Some(key_path) = &entry.mcp_key_path {
        object.insert(
            "mcp_key_path".to_string(),
            serde_json::Value::Array(
                key_path
                    .iter()
                    .map(|value| serde_json::Value::String(value.clone()))
                    .collect(),
            ),
        );
    }
    if !entry.rules_paths.is_empty() {
        object.insert(
            "rules_paths".to_string(),
            serde_json::Value::Array(
                entry
                    .rules_paths
                    .iter()
                    .map(|value| serde_json::Value::String(value.clone()))
                    .collect(),
            ),
        );
    }
    if !entry.aliases.is_empty() {
        object.insert(
            "aliases".to_string(),
            serde_json::Value::Array(
                entry
                    .aliases
                    .iter()
                    .map(|value| serde_json::Value::String(value.clone()))
                    .collect(),
            ),
        );
    }
    let install = serde_json::to_value(&entry.install).unwrap_or_else(|_| serde_json::json!({}));
    object.insert("install".to_string(), install);
    serde_json::Value::Object(object)
}

fn entry_from_input(input: &DiscoveredClientInput) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    object.insert(
        "name".to_string(),
        serde_json::Value::String(input.name.clone()),
    );
    object.insert(
        "type".to_string(),
        serde_json::Value::String(
            input
                .client_type
                .clone()
                .unwrap_or_else(|| "AI Agent".to_string()),
        ),
    );
    object.insert(
        "backup_suffix".to_string(),
        serde_json::Value::String(DEFAULT_BACKUP_SUFFIX.to_string()),
    );
    object.insert(
        "auto_discovered".to_string(),
        serde_json::Value::Bool(false),
    );
    if let Some(skills_path) = &input.skills_path {
        object.insert(
            "skills_paths".to_string(),
            serde_json::Value::Array(vec![serde_json::Value::String(skills_path.clone())]),
        );
    }
    if let Some(config_path) = &input.config_path {
        object.insert(
            "config_path".to_string(),
            serde_json::Value::String(config_path.clone()),
        );
        object.insert(
            "format".to_string(),
            serde_json::Value::String(
                input
                    .mcp_format
                    .clone()
                    .unwrap_or_else(|| "json".to_string()),
            ),
        );
        let key_path = if input.mcp_key_path.is_empty() {
            vec!["mcpServers".to_string()]
        } else {
            input.mcp_key_path.clone()
        };
        object.insert(
            "mcp_key_path".to_string(),
            serde_json::Value::Array(
                key_path
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
    }
    if !input.mcp_attach.is_empty() {
        object.insert(
            "mcp_attach".to_string(),
            serde_json::Value::Array(
                input
                    .mcp_attach
                    .iter()
                    .map(|value| serde_json::Value::String(value.clone()))
                    .collect(),
            ),
        );
    }
    if !input.aliases.is_empty() {
        object.insert(
            "aliases".to_string(),
            serde_json::Value::Array(
                input
                    .aliases
                    .iter()
                    .map(|value| serde_json::Value::String(value.clone()))
                    .collect(),
            ),
        );
    }
    if let Some(scan_dir) = &input.scan_dir {
        object.insert(
            "scan_dir".to_string(),
            serde_json::Value::String(scan_dir.clone()),
        );
    }
    if let Some(install) = &input.install {
        object.insert(
            "install".to_string(),
            serde_json::to_value(install).unwrap_or_else(|_| serde_json::json!({})),
        );
    }
    serde_json::Value::Object(object)
}

fn render_sequence_block(entry: &serde_json::Value) -> Result<String, AppError> {
    let rendered = emit_yaml_deterministic(&serde_json::Value::Array(vec![entry.clone()]))?;
    Ok(rendered.trim_end_matches(['\r', '\n']).to_string())
}

fn append_entry_preserving(
    paths: &AppPaths,
    entry: &serde_json::Value,
    backup: bool,
) -> Result<BootstrapWriteResult, AppError> {
    let path = paths.discovered_tools_path();
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(config_error(format!(
                "cannot read discovered tools: {error}"
            )))
        }
    };
    let rendered = if raw.trim().is_empty() {
        emit_yaml_deterministic(&serde_json::Value::Array(vec![entry.clone()]))?
    } else {
        let parsed = parse_yaml_tolerant(&raw)?;
        match parsed {
            serde_json::Value::Array(items) if items.is_empty() => {
                emit_yaml_deterministic(&serde_json::Value::Array(vec![entry.clone()]))?
            }
            serde_json::Value::Array(_) => {
                let document = YamlSpanDocument::new(&raw)?;
                document.append_sequence_item(&render_sequence_block(entry)?)
            }
            _ => return Err(config_error("discovered_tools.yaml root must be a list")),
        }
    };
    validate_discovered(&rendered)?;
    let write = atomic_write_yaml(
        &path,
        rendered.as_bytes(),
        yaml_file_mode(&path, 0o644),
        backup,
    )?;
    Ok(BootstrapWriteResult {
        status: "ok".to_string(),
        message: "已追加客户端".to_string(),
        path: path.to_string_lossy().into_owned(),
        backup: write.backup,
        dry_run: false,
    })
}

fn validate_discovered(rendered: &str) -> Result<(), AppError> {
    validate_yaml(rendered)?;
    let parsed = parse_yaml_tolerant(rendered)?;
    if !parsed.is_array() {
        return Err(config_error("discovered_tools.yaml root must be a list"));
    }
    Ok(())
}

pub fn add_discovered_client(
    paths: &AppPaths,
    input: &DiscoveredClientInput,
    dry_run: bool,
    backup: bool,
) -> Result<BootstrapWriteResult, AppError> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "client name must not be empty",
        ));
    }
    let discovered = load_discovered(paths)?;
    let target = normalized_name(name);
    if discovered.iter().any(|entry| {
        entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|existing| normalized_name(existing) == target)
    }) {
        return Ok(BootstrapWriteResult {
            status: "unchanged".to_string(),
            message: format!("客户端 {name:?} 已存在"),
            path: paths.discovered_tools_path().to_string_lossy().into_owned(),
            backup: None,
            dry_run,
        });
    }
    let entry = entry_from_input(input);
    let path = paths.discovered_tools_path();
    if dry_run {
        let mut preview = discovered.clone();
        preview.push(entry);
        let rendered = emit_yaml_deterministic(&serde_json::Value::Array(preview))?;
        return Ok(BootstrapWriteResult {
            status: "dry-run".to_string(),
            message: rendered,
            path: path.to_string_lossy().into_owned(),
            backup: None,
            dry_run: true,
        });
    }
    append_entry_preserving(paths, &entry, backup)
}

pub fn update_discovered_client(
    paths: &AppPaths,
    input: &UpdateDiscoveredClientInput,
    dry_run: bool,
) -> Result<BootstrapWriteResult, AppError> {
    let name = input.name.trim();
    let target = normalized_name(name);
    let discovered = load_discovered(paths)?;
    let Some(index) = discovered.iter().position(|entry| {
        entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|existing| normalized_name(existing) == target)
    }) else {
        return add_discovered_client(
            paths,
            &DiscoveredClientInput {
                name: name.to_string(),
                skills_path: input
                    .skills_paths
                    .as_ref()
                    .and_then(|items| items.first())
                    .cloned(),
                config_path: input.mcp_config_path.clone(),
                install: if input.app_bundles.is_some()
                    || input.commands.is_some()
                    || input.config_paths.is_some()
                {
                    Some(InstallEvidence {
                        app_bundles: input.app_bundles.clone().unwrap_or_default(),
                        commands: input.commands.clone().unwrap_or_default(),
                        config_paths: input.config_paths.clone().unwrap_or_default(),
                    })
                } else {
                    None
                },
                scan_dir: input.scan_dir.clone(),
                ..DiscoveredClientInput::default()
            },
            dry_run,
            true,
        );
    };
    let mut updated = discovered[index].clone();
    let object = updated
        .as_object_mut()
        .ok_or_else(|| config_error("discovered client entry must be a mapping"))?;
    if input.app_bundles.is_some() || input.commands.is_some() || input.config_paths.is_some() {
        let install = object
            .entry("install")
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if !install.is_object() {
            *install = serde_json::Value::Object(serde_json::Map::new());
        }
        let install = install.as_object_mut().expect("object ensured");
        if let Some(values) = &input.app_bundles {
            install.insert("app_bundles".to_string(), serde_json::json!(values));
        }
        if let Some(values) = &input.commands {
            install.insert("commands".to_string(), serde_json::json!(values));
        }
        if let Some(values) = &input.config_paths {
            install.insert("config_paths".to_string(), serde_json::json!(values));
        }
    }
    if let Some(values) = &input.skills_paths {
        object.insert("skills_paths".to_string(), serde_json::json!(values));
    }
    if let Some(value) = &input.mcp_config_path {
        object.insert("config_path".to_string(), serde_json::json!(value));
    }
    if let Some(value) = &input.scan_dir {
        object.insert("scan_dir".to_string(), serde_json::json!(value));
    }
    let path = paths.discovered_tools_path();
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(config_error(format!(
                "cannot read discovered tools: {error}"
            )))
        }
    };
    let rendered = if raw.trim().is_empty() {
        emit_yaml_deterministic(&serde_json::Value::Array(discovered))?
    } else {
        let document = YamlSpanDocument::new(&raw)?;
        let item = document
            .sequence_items()
            .into_iter()
            .find(|item| {
                item.scalar_fields
                    .get("name")
                    .is_some_and(|existing| normalized_name(existing) == target)
            })
            .ok_or_else(|| config_error("cannot locate discovered client entry in YAML source"))?;
        document.replace_sequence_item(&item, &render_sequence_block(&updated)?)
    };
    validate_discovered(&rendered)?;
    if dry_run {
        return Ok(BootstrapWriteResult {
            status: "dry-run".to_string(),
            message: rendered,
            path: path.to_string_lossy().into_owned(),
            backup: None,
            dry_run: true,
        });
    }
    let write = atomic_write_yaml(
        &path,
        rendered.as_bytes(),
        yaml_file_mode(&path, 0o644),
        true,
    )?;
    Ok(BootstrapWriteResult {
        status: "ok".to_string(),
        message: format!("已更新客户端 {name:?}"),
        path: path.to_string_lossy().into_owned(),
        backup: write.backup,
        dry_run: false,
    })
}

fn remove_discovered_internal(
    paths: &AppPaths,
    name: &str,
    dry_run: bool,
    record_tombstone: bool,
) -> Result<BootstrapWriteResult, AppError> {
    let discovered = load_discovered(paths)?;
    let target = normalized_name(name);
    let matches: Vec<usize> = discovered
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|existing| normalized_name(existing) == target)
        })
        .map(|(index, _)| index)
        .collect();
    let path = paths.discovered_tools_path();
    if matches.is_empty() {
        return Ok(BootstrapWriteResult {
            status: "unchanged".to_string(),
            message: format!("discovered 中无 {name:?}"),
            path: path.to_string_lossy().into_owned(),
            backup: None,
            dry_run,
        });
    }
    let raw = fs::read_to_string(&path)
        .map_err(|error| config_error(format!("cannot read discovered tools: {error}")))?;
    let mut current = raw.clone();
    for _ in &matches {
        let document = YamlSpanDocument::new(&current)?;
        let Some(item) = document.sequence_items().into_iter().find(|item| {
            item.scalar_fields
                .get("name")
                .is_some_and(|existing| normalized_name(existing) == target)
        }) else {
            break;
        };
        current = document.remove_sequence_item(&item);
    }
    validate_discovered(&current)?;
    let message = format!("已移除客户端 {name:?}（{} 条）", matches.len());
    if dry_run {
        return Ok(BootstrapWriteResult {
            status: "dry-run".to_string(),
            message,
            path: path.to_string_lossy().into_owned(),
            backup: None,
            dry_run: true,
        });
    }
    let write = atomic_write_yaml(
        &path,
        current.as_bytes(),
        yaml_file_mode(&path, 0o644),
        true,
    )?;
    if record_tombstone {
        update_default_tombstone(paths, name, true, false)?;
    }
    Ok(BootstrapWriteResult {
        status: "ok".to_string(),
        message,
        path: path.to_string_lossy().into_owned(),
        backup: write.backup,
        dry_run: false,
    })
}

pub fn remove_discovered_client(
    paths: &AppPaths,
    name: &str,
    dry_run: bool,
) -> Result<BootstrapWriteResult, AppError> {
    remove_discovered_internal(paths, name, dry_run, true)
}

pub fn seed_default_clients_for_platform(
    paths: &AppPaths,
    platform: RegistryPlatform,
    dry_run: bool,
) -> Result<SeedDefaultClientsResult, AppError> {
    let default_config = seed_default_config(paths, dry_run)?;
    let registry = builtin_registry(platform)?;
    let discovered = load_discovered(paths)?;
    let tombstones = deleted_default_clients(paths)?;
    let existing_names: BTreeSet<String> = discovered
        .iter()
        .filter_map(|entry| entry.get("name").and_then(serde_json::Value::as_str))
        .map(normalized_name)
        .collect();
    let mut results = Vec::new();
    let mut new_entries = Vec::new();
    let mut unchanged = 0usize;
    let mut tombstoned = 0usize;
    for entry in &registry {
        let normalized = normalized_name(&entry.name);
        if existing_names.contains(&normalized) {
            unchanged += 1;
            results.push(SeedClientItem {
                name: entry.name.clone(),
                status: "unchanged".to_string(),
                message: "already present".to_string(),
            });
        } else if tombstones.contains(&normalized) {
            tombstoned += 1;
            results.push(SeedClientItem {
                name: entry.name.clone(),
                status: "tombstoned".to_string(),
                message: "用户已删除，保持隐藏".to_string(),
            });
        } else {
            new_entries.push(entry_from_registry(entry));
            results.push(SeedClientItem {
                name: entry.name.clone(),
                status: if dry_run { "dry-run" } else { "ok" }.to_string(),
                message: if dry_run {
                    "would seed".to_string()
                } else {
                    "seeded".to_string()
                },
            });
        }
    }
    let discovered_path = paths.discovered_tools_path();
    let mut backup = None;
    if !dry_run && !new_entries.is_empty() {
        let mut next = discovered.clone();
        next.extend(new_entries.iter().cloned());
        let write = save_discovered(paths, &next, false, true)?;
        backup = write.backup;
    }
    let added = new_entries.len();
    Ok(SeedDefaultClientsResult {
        status: if dry_run { "dry-run" } else { "ok" }.to_string(),
        added,
        unchanged,
        tombstoned,
        total: registry.len(),
        results,
        default_config,
        path: discovered_path,
        backup,
    })
}

pub fn seed_default_clients(
    paths: &AppPaths,
    dry_run: bool,
) -> Result<SeedDefaultClientsResult, AppError> {
    seed_default_clients_for_platform(paths, current_registry_platform(), dry_run)
}

pub fn restore_default_clients(
    paths: &AppPaths,
    names: Option<&[String]>,
    dry_run: bool,
) -> Result<SeedDefaultClientsResult, AppError> {
    let mut state = load_state(paths)?;
    let mut tombstones = deleted_default_clients(paths)?;
    let changed = if let Some(names) = names {
        let mut changed = false;
        for name in names {
            changed |= tombstones.remove(&normalized_name(name));
        }
        changed
    } else {
        let changed = !tombstones.is_empty();
        tombstones.clear();
        changed
    };
    if changed && !dry_run {
        let object = state
            .as_object_mut()
            .ok_or_else(|| config_error("state.yaml root must be a mapping"))?;
        object.insert(
            "deleted_default_clients".to_string(),
            serde_json::Value::Array(
                tombstones
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
        save_state(paths, &state, false)?;
    }
    seed_default_clients(paths, dry_run)
}

pub fn effective_tools(
    paths: &AppPaths,
    config: &serde_json::Value,
) -> Result<Vec<serde_json::Value>, AppError> {
    let mut combined = Vec::new();
    for section in ["mcp_tools", "tools"] {
        if let Some(items) = config.get(section).and_then(serde_json::Value::as_array) {
            combined.extend(items.iter().cloned());
        }
    }
    combined.extend(load_discovered(paths)?);
    Ok(combined)
}

fn find_client_entry(
    paths: &AppPaths,
    config: &serde_json::Value,
    name: &str,
) -> Result<Option<serde_json::Value>, AppError> {
    let target = normalized_name(name);
    Ok(effective_tools(paths, config)?.into_iter().find(|entry| {
        entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|existing| normalized_name(existing) == target)
    }))
}

pub fn cleanup_config_only_client(
    paths: &AppPaths,
    config: &serde_json::Value,
    name: &str,
    detector: &dyn InstallDetector,
    dry_run: bool,
) -> Result<BootstrapWriteResult, AppError> {
    let Some(target) = find_client_entry(paths, config, name)? else {
        return Ok(BootstrapWriteResult {
            status: "error".to_string(),
            message: format!("未找到客户端 {name:?}"),
            path: String::new(),
            backup: None,
            dry_run,
        });
    };
    let display_name = target
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(name)
        .to_string();
    let detection = detector.detect(&target);
    if detection.install_state == "installed" {
        return Ok(BootstrapWriteResult {
            status: "skip".to_string(),
            message: format!("{display_name:?} 已安装（有 app/cli），不应清理配置"),
            path: String::new(),
            backup: None,
            dry_run,
        });
    }
    if detection.install_state != "config_only" {
        return Ok(BootstrapWriteResult {
            status: "skip".to_string(),
            message: format!(
                "{display_name:?} 无配置可清理（{}）",
                detection.install_state
            ),
            path: String::new(),
            backup: None,
            dry_run,
        });
    }
    let files = collect_existing_config_files(&detection, &target, paths.user_home());
    if files.is_empty() {
        return Ok(BootstrapWriteResult {
            status: "unchanged".to_string(),
            message: "未找到配置文件（可能已被清理）".to_string(),
            path: String::new(),
            backup: None,
            dry_run,
        });
    }
    if dry_run {
        return Ok(BootstrapWriteResult {
            status: "dry-run".to_string(),
            message: format!("将删除 {} 个配置文件", files.len()),
            path: String::new(),
            backup: None,
            dry_run: true,
        });
    }
    let mut backups = Vec::new();
    let mut removed = Vec::new();
    for file in &files {
        match AtomicFileStore::always().backup_sensitive(Path::new(file)) {
            Ok(record) => {
                if let Err(error) = fs::remove_file(file) {
                    rollback_removed_files(&removed, &backups);
                    return Err(AppError::new(
                        ErrorCode::ExecutionError,
                        format!("删除失败: {error}"),
                    ));
                }
                removed.push(file.clone());
                backups.push(record.path);
            }
            Err(error) => {
                rollback_removed_files(&removed, &backups);
                return Err(error);
            }
        }
    }
    Ok(BootstrapWriteResult {
        status: "ok".to_string(),
        message: format!("已删除 {} 个配置文件", files.len()),
        path: String::new(),
        backup: Some(backups.join(", ")),
        dry_run: false,
    })
}

fn rollback_removed_files(removed: &[String], backups: &[String]) {
    for (file, backup) in removed.iter().zip(backups.iter()) {
        if let Ok(bytes) = fs::read(backup) {
            let _ = AtomicFileStore::always().atomic_write_with_options(
                Path::new(file),
                &bytes,
                FileMode::Preserve,
                AtomicWriteOptions { backup: false },
            );
        }
    }
}

fn collect_existing_config_files(
    detection: &InstallDetection,
    target: &serde_json::Value,
    home_root: &Path,
) -> Vec<String> {
    let mut files = Vec::new();
    for candidate in &detection.config_paths {
        if Path::new(candidate).is_file() && !files.contains(candidate) {
            files.push(candidate.clone());
        }
    }
    if let Some(raw) = target
        .get("config_path")
        .and_then(serde_json::Value::as_str)
    {
        let expanded = expand_registry_path(raw, home_root);
        if expanded.is_file() {
            let text = expanded.to_string_lossy().into_owned();
            if !files.contains(&text) {
                files.push(text);
            }
        }
    }
    files
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedClientStep {
    pub step: String,
    pub status: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveManagedClientResult {
    pub status: String,
    pub message: String,
    pub path: String,
    pub files: Vec<String>,
    pub backup: Option<String>,
    pub steps: Vec<ManagedClientStep>,
}

pub fn remove_managed_client(
    paths: &AppPaths,
    config: &serde_json::Value,
    name: &str,
    detector: &dyn InstallDetector,
    dry_run: bool,
) -> Result<RemoveManagedClientResult, AppError> {
    let target = normalized_name(name);
    let mut matches = Vec::new();
    for section in ["mcp_tools", "tools"] {
        if let Some(items) = config.get(section).and_then(serde_json::Value::as_array) {
            for tool in items {
                if tool
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|existing| normalized_name(existing) == target)
                {
                    matches.push(tool.clone());
                }
            }
        }
    }
    for tool in load_discovered(paths)? {
        if tool
            .get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|existing| normalized_name(existing) == target)
        {
            matches.push(tool);
        }
    }
    for tool in &matches {
        if detector.detect(tool).install_state == "installed" {
            let display = tool
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(name);
            return Ok(RemoveManagedClientResult {
                status: "skip".to_string(),
                message: format!("{display:?} 已安装（有 app/cli），不应删除"),
                path: String::new(),
                files: Vec::new(),
                backup: None,
                steps: Vec::new(),
            });
        }
    }
    let mut steps = Vec::new();
    let mut backup_records = Vec::new();
    let mut all_files = Vec::new();
    for tool in &matches {
        let detection = detector.detect(tool);
        for file in collect_existing_config_files(&detection, tool, paths.user_home()) {
            if !all_files.contains(&file) {
                all_files.push(file);
            }
        }
    }
    let config_status = if all_files.is_empty() {
        "unchanged"
    } else if dry_run {
        "dry-run"
    } else {
        let mut failed = false;
        for file in &all_files {
            match AtomicFileStore::always().backup_sensitive(Path::new(file)) {
                Ok(record) => {
                    backup_records.push(record.path);
                    if let Err(error) = fs::remove_file(file) {
                        steps.push(ManagedClientStep {
                            step: "config".to_string(),
                            status: "error".to_string(),
                            message: format!("删除 {file} 失败: {error}"),
                            path: Some(file.clone()),
                            backup: None,
                            files: Vec::new(),
                        });
                        failed = true;
                    }
                }
                Err(error) => {
                    steps.push(ManagedClientStep {
                        step: "config".to_string(),
                        status: "error".to_string(),
                        message: format!("备份 {file} 失败: {}", error.message),
                        path: Some(file.clone()),
                        backup: None,
                        files: Vec::new(),
                    });
                    failed = true;
                }
            }
        }
        if failed {
            "error"
        } else {
            "ok"
        }
    };
    steps.push(ManagedClientStep {
        step: "config".to_string(),
        status: config_status.to_string(),
        message: if dry_run {
            format!("将删除残留配置 {} 个", all_files.len())
        } else {
            format!("残留配置 {} 个", all_files.len())
        },
        path: None,
        backup: None,
        files: all_files.clone(),
    });
    let mut links = Vec::new();
    for tool in &matches {
        for raw in string_list(tool, "skills_paths") {
            let expanded = expand_registry_path(&raw, paths.user_home());
            let is_symlink = fs::symlink_metadata(&expanded)
                .map(|metadata| metadata.file_type().is_symlink())
                .unwrap_or(false);
            if is_symlink && !links.contains(&expanded) {
                links.push(expanded);
            }
        }
    }
    let mut links_failed = false;
    if !dry_run {
        for link in &links {
            if let Err(error) = fs::remove_file(link) {
                links_failed = true;
                steps.push(ManagedClientStep {
                    step: "skills".to_string(),
                    status: "error".to_string(),
                    message: format!("删除链接 {} 失败: {error}", link.display()),
                    path: Some(link.to_string_lossy().into_owned()),
                    backup: None,
                    files: Vec::new(),
                });
            }
        }
    }
    steps.push(ManagedClientStep {
        step: "skills".to_string(),
        status: if links.is_empty() {
            "unchanged"
        } else if links_failed {
            "error"
        } else if dry_run {
            "dry-run"
        } else {
            "ok"
        }
        .to_string(),
        message: if dry_run {
            format!("将删除 skills 链接 {} 个", links.len())
        } else {
            format!("skills 链接 {} 个", links.len())
        },
        path: None,
        backup: None,
        files: links
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
    });
    let discovered = remove_discovered_client(paths, name, dry_run)?;
    steps.push(ManagedClientStep {
        step: "discovered".to_string(),
        status: discovered.status.clone(),
        message: discovered.message,
        path: Some(discovered.path),
        backup: discovered.backup,
        files: Vec::new(),
    });
    let disable = overlays::append_disabled_tool(
        &paths.config_path(),
        paths.user_home(),
        &paths.local_overrides_path(),
        name,
        dry_run,
    )?;
    steps.push(ManagedClientStep {
        step: "disable".to_string(),
        status: disable.status.clone(),
        message: "本机停用标记已写入 overlay".to_string(),
        path: Some(disable.path.to_string_lossy().into_owned()),
        backup: disable.backup,
        files: Vec::new(),
    });
    let status = if steps.iter().any(|step| step.status == "error") {
        "error"
    } else if steps.iter().any(|step| step.status == "ok") {
        "ok"
    } else if steps.iter().any(|step| step.status == "dry-run") {
        "dry-run"
    } else {
        "unchanged"
    };
    Ok(RemoveManagedClientResult {
        status: status.to_string(),
        message: format!(
            "移除客户端 {name:?}（discovered: {}，本机停用: {}）",
            discovered.status, disable.status
        ),
        path: String::new(),
        files: all_files,
        backup: if backup_records.is_empty() {
            None
        } else {
            Some(backup_records.join(", "))
        },
        steps,
    })
}
