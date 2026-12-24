use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use sms_config::bootstrap::InstallDetection;
use sms_config::registry::{expand_registry_path, normalized_name};
use sms_contracts::cleanup::{ScanResult, SkillLinkForm};
use sms_contracts::commands::{GenerateSnapshotRequest, GetSnapshotRequest};
use sms_contracts::snapshot::{
    AgentSnapshot, AppInfo, ClientCandidate, ClientSkillState, DshPluginsReport, DshSummary,
    EndpointRecord, ManagementSnapshot, McpClientState, McpWorkspace, SettingsView, SkillMeta,
    SkillRow, SkillsSnapshot, SnapshotComparison,
};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::{is_link_like, AppPaths};
use sms_skills::discover::{read_nested_meta, scan_skill_nesting};
use sms_skills::frontmatter::{read_skill_metadata, SkillMetadata};

use crate::diff;
use crate::discovery::{self, EffectiveTool};

#[derive(Debug, Clone)]
pub struct ManagementSnapshotBuilder {
    active_profile: String,
    config: serde_json::Value,
    scan_result: ScanResult,
    unified_dir: String,
    home_root: Option<PathBuf>,
    install_detections: BTreeMap<String, InstallDetection>,
    observed_attach: BTreeMap<String, Vec<String>>,
    skill_link_forms: BTreeMap<String, SkillLinkForm>,
    native_disabled: BTreeMap<String, BTreeSet<String>>,
    app: Option<AppInfo>,
    settings: Option<SettingsView>,
    dsh: Option<DshPluginsReport>,
    mcp_workspace: Option<McpWorkspace>,
    discovered_candidates: Option<Vec<ClientCandidate>>,
    generated_at: Option<DateTime<Utc>>,
}

impl ManagementSnapshotBuilder {
    pub fn from_scan(config: serde_json::Value, scan_result: ScanResult) -> Self {
        let active_profile = config
            .get("active_profile")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let unified_dir = config
            .get("unified_skills_dir")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("~/.skills")
            .to_string();
        Self {
            active_profile,
            config,
            scan_result,
            unified_dir,
            home_root: None,
            install_detections: BTreeMap::new(),
            observed_attach: BTreeMap::new(),
            skill_link_forms: BTreeMap::new(),
            native_disabled: BTreeMap::new(),
            app: None,
            settings: None,
            dsh: None,
            mcp_workspace: None,
            discovered_candidates: None,
            generated_at: None,
        }
    }

    pub fn with_active_profile(mut self, value: impl Into<String>) -> Self {
        self.active_profile = value.into();
        self
    }

    pub fn with_unified_dir(mut self, value: impl Into<String>) -> Self {
        self.unified_dir = value.into();
        self
    }

    pub fn with_home_root(mut self, value: impl Into<PathBuf>) -> Self {
        self.home_root = Some(value.into());
        self
    }

    pub fn with_install_detections(mut self, value: BTreeMap<String, InstallDetection>) -> Self {
        self.install_detections = normalize_key_map(value);
        self
    }

    pub fn with_observed_attach(mut self, value: BTreeMap<String, Vec<String>>) -> Self {
        self.observed_attach = normalize_key_map(value);
        self
    }

    pub fn with_skill_link_forms(mut self, value: BTreeMap<String, SkillLinkForm>) -> Self {
        self.skill_link_forms = normalize_key_map(value);
        self
    }

    pub fn with_native_disabled(mut self, value: BTreeMap<String, BTreeSet<String>>) -> Self {
        self.native_disabled = normalize_key_map(value);
        self
    }

    pub fn with_app(mut self, value: AppInfo) -> Self {
        self.app = Some(value);
        self
    }

    pub fn with_settings(mut self, value: SettingsView) -> Self {
        self.settings = Some(value);
        self
    }

    pub fn with_dsh(mut self, value: DshPluginsReport) -> Self {
        self.dsh = Some(value);
        self
    }

    pub fn with_mcp_workspace(mut self, value: McpWorkspace) -> Self {
        self.mcp_workspace = Some(value);
        self
    }

    pub fn with_discovered_candidates(mut self, value: Vec<ClientCandidate>) -> Self {
        self.discovered_candidates = Some(value);
        self
    }

    pub fn with_generated_at(mut self, value: DateTime<Utc>) -> Self {
        self.generated_at = Some(value);
        self
    }

    pub fn build(self) -> Result<ManagementSnapshot, AppError> {
        let effective_tools =
            discovery::merge_config_and_clients(&self.config, &self.scan_result.clients);
        crate::combined::validate_attachment(&self.config, &effective_tools)?;
        let clients_by_name: BTreeMap<String, ClientCandidate> = self
            .scan_result
            .clients
            .iter()
            .map(|client| (normalized_name(&client.name), client.clone()))
            .collect();
        let active_profile = self.active_profile.clone();
        let endpoints = parse_endpoints(&self.config)?;
        let endpoint_keys: Vec<String> = endpoints.iter().map(|item| item.key.clone()).collect();
        let home_root = self.home_root.as_deref();
        let mut skill_names: Vec<String> = self
            .scan_result
            .skills
            .iter()
            .map(|skill| skill.name.clone())
            .collect();
        skill_names.sort();
        skill_names.dedup();
        let skill_meta = build_skill_meta(&self.scan_result.skills, home_root);
        let skill_nesting = build_skill_nesting(&self.unified_dir, home_root);
        let nested_meta = build_nested_meta(&self.unified_dir, home_root, &skill_nesting);
        let skill_inventory = SkillInventory {
            names: skill_names,
            meta: skill_meta,
            nesting: skill_nesting,
            nested_meta,
        };

        let detections: BTreeMap<String, InstallDetection> = effective_tools
            .iter()
            .map(|tool| {
                let key = normalized_name(&tool.name);
                let detection = self
                    .install_detections
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| inferred_detection(clients_by_name.get(&key)));
                (key, detection)
            })
            .collect();

        let mut agents: Vec<AgentSnapshot> = effective_tools
            .iter()
            .map(|tool| {
                let key = normalized_name(&tool.name);
                let detection = detections.get(&key).cloned().unwrap_or_default();
                let stats = client_skill_stats(
                    tool,
                    &self.scan_result,
                    &skill_inventory.names,
                    home_root,
                    &self.native_disabled,
                );
                let skill_link_form = self
                    .skill_link_forms
                    .get(&key)
                    .copied()
                    .unwrap_or_else(|| infer_skill_link_form(tool, &self.scan_result, &key));
                AgentSnapshot {
                    aliases: tool.aliases.clone(),
                    app_paths: detection.app_paths.clone(),
                    auto_configurable: tool.auto_configurable(),
                    cli_paths: detection.cli_paths.clone(),
                    config_paths: detection.config_paths.clone(),
                    expanded_paths: stats.expanded_paths,
                    fix_supported: tool.fix_supported,
                    has_explicit_attach: tool.has_explicit_attach,
                    install_state: detection.install_state,
                    installed: detection.installed,
                    is_agent: !tool.non_agent,
                    mcp_attach: resolved_attach(tool, &endpoint_keys),
                    mcp_config_path: tool.config_path.clone(),
                    name: tool.name.clone(),
                    skill_link_form,
                    skills_compliant: detection.installed
                        && crate::combined::skills_compliant(&tool.name, &self.scan_result),
                    skills_dir_found: stats.dir_found,
                    skills_enabled_count: stats.enabled_count,
                    skills_paths: tool.skills_paths.clone(),
                    skills_total: stats.total,
                    supports_mcp: tool.supports_mcp(),
                    r#type: tool.client_type.clone(),
                }
            })
            .collect();
        agents.sort_by(|left, right| {
            type_rank(&left.r#type)
                .cmp(&type_rank(&right.r#type))
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        });

        let discovered_candidates = self.discovered_candidates.unwrap_or_else(|| {
            let declared: BTreeSet<String> = ["mcp_tools", "tools"]
                .iter()
                .flat_map(|field| {
                    self.config
                        .get(*field)
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|entry| {
                            entry
                                .get("name")
                                .and_then(serde_json::Value::as_str)
                                .map(normalized_name)
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
            self.scan_result
                .clients
                .iter()
                .filter(|client| !declared.contains(&normalized_name(&client.name)))
                .cloned()
                .collect()
        });

        let mcp = match self.mcp_workspace {
            Some(workspace) => workspace,
            None => build_mcp_workspace(
                &effective_tools,
                &detections,
                &endpoints,
                &endpoint_keys,
                &self.observed_attach,
            ),
        };

        let skills = build_skills_snapshot(
            &self.scan_result,
            &effective_tools,
            &detections,
            &self.unified_dir,
            &skill_inventory,
            &self.skill_link_forms,
            &self.native_disabled,
        );

        let settings = match self.settings {
            Some(settings) => settings,
            None => build_settings_view(&self.config, &active_profile, &self.unified_dir)?,
        };
        let app = match self.app {
            Some(app) => app,
            None => default_app_info()?,
        };
        let dsh = self.dsh.unwrap_or_else(empty_dsh_report);
        let generated_at = self.generated_at.unwrap_or_else(Utc::now);

        Ok(ManagementSnapshot {
            active_profile,
            agents,
            app,
            discovered_candidates,
            dsh,
            generated_at,
            mcp,
            schema_version: 1,
            settings,
            skills,
        })
    }
}

pub fn build_management_snapshot(
    builder: ManagementSnapshotBuilder,
) -> Result<ManagementSnapshot, AppError> {
    builder.build()
}

pub fn get_snapshot(
    paths: &AppPaths,
    request: &GetSnapshotRequest,
    mut builder: ManagementSnapshotBuilder,
) -> Result<ManagementSnapshot, AppError> {
    if !request.only.is_empty() {
        let _ = discovery::parse_only(&request.only)?;
    }
    if builder.home_root.is_none() {
        builder.home_root = Some(paths.user_home().to_path_buf());
    }
    if let Some(profile) = request
        .profile
        .as_deref()
        .filter(|profile| !profile.trim().is_empty())
    {
        builder = builder.with_active_profile(profile);
    }
    builder.build()
}

#[derive(Debug, Clone)]
pub struct SnapshotService {
    paths: AppPaths,
}

impl SnapshotService {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn get_snapshot(
        &self,
        request: &GetSnapshotRequest,
        builder: ManagementSnapshotBuilder,
    ) -> Result<ManagementSnapshot, AppError> {
        get_snapshot(&self.paths, request, builder)
    }

    pub fn get_snapshot_comparison(
        &self,
        request: &GetSnapshotRequest,
        builder: ManagementSnapshotBuilder,
    ) -> Result<SnapshotComparison, AppError> {
        let current = self.get_snapshot(request, builder)?;
        diff::get_snapshot_comparison(&self.paths, request, &current)
    }

    pub fn generate_snapshot_and_compare(
        &self,
        request: &GenerateSnapshotRequest,
        mut builder: ManagementSnapshotBuilder,
    ) -> Result<SnapshotComparison, AppError> {
        if builder.home_root.is_none() {
            builder.home_root = Some(self.paths.user_home().to_path_buf());
        }
        if let Some(profile) = request
            .profile
            .as_deref()
            .filter(|profile| !profile.trim().is_empty())
        {
            builder = builder.with_active_profile(profile);
        }
        let current = builder.build()?;
        diff::generate_snapshot_and_compare(&self.paths, request, &current)
    }
}

pub fn empty_dsh_report() -> DshPluginsReport {
    DshPluginsReport {
        dsh_home: String::new(),
        profiles: Vec::new(),
        profiles_dir: String::new(),
        reason: "未找到 DSH profile 目录".to_string(),
        secrets_redacted: true,
        summary: DshSummary {
            broken: 0,
            enabled: 0,
            installed_only: 0,
            plugins: 0,
            profiles: 0,
        },
    }
}

pub fn app_info_from_version(version: &str) -> AppInfo {
    AppInfo {
        build: 0,
        build_number: 0,
        full: version.to_string(),
        semver_ok: version.split('.').count() == 3,
        version: version.to_string(),
    }
}

fn default_app_info() -> Result<AppInfo, AppError> {
    let version = env!("CARGO_PKG_VERSION");
    Ok(app_info_from_version(version))
}

fn inferred_detection(client: Option<&ClientCandidate>) -> InstallDetection {
    match client {
        Some(client) if !client.skills_paths.is_empty() || client.config_path.is_some() => {
            InstallDetection {
                installed: true,
                install_state: "installed".to_string(),
                app_paths: Vec::new(),
                cli_paths: Vec::new(),
                config_paths: client.config_path.iter().cloned().collect(),
            }
        }
        _ => InstallDetection::default(),
    }
}

fn type_rank(client_type: &str) -> usize {
    match client_type {
        discovery::AI_AGENT => 0,
        discovery::AI_IDE => 1,
        discovery::IDE_PLUGIN => 2,
        _ => 3,
    }
}

fn normalize_key_map<T>(value: BTreeMap<String, T>) -> BTreeMap<String, T> {
    value
        .into_iter()
        .map(|(key, item)| (normalized_name(&key), item))
        .collect()
}

fn build_mcp_workspace(
    tools: &[EffectiveTool],
    detections: &BTreeMap<String, InstallDetection>,
    endpoints: &[EndpointRecord],
    endpoint_keys: &[String],
    observed_attach: &BTreeMap<String, Vec<String>>,
) -> McpWorkspace {
    let endpoint_status = endpoints
        .iter()
        .map(|endpoint| sms_mcp::not_run_endpoint_result(&endpoint.key, &endpoint.name))
        .collect();
    let mut clients = Vec::new();
    for tool in tools {
        if tool.non_agent {
            continue;
        }
        let key = normalized_name(&tool.name);
        let detection = detections.get(&key).cloned().unwrap_or_default();
        if detection.install_state == "none" {
            continue;
        }
        let supports_mcp = tool.supports_mcp();
        let auto_configurable = tool.auto_configurable();
        let expected_attach = resolved_attach(tool, endpoint_keys);
        let mut observed = observed_attach
            .get(&key)
            .cloned()
            .unwrap_or_else(|| string_list(tool.raw.get("observed_attach")));
        observed.sort();
        observed.dedup();
        let missing_attach = expected_attach
            .iter()
            .filter(|item| !observed.contains(item))
            .cloned()
            .collect();
        let undeclared_attach = observed
            .iter()
            .filter(|item| !expected_attach.contains(item))
            .cloned()
            .collect();
        clients.push(McpClientState {
            auto_configurable,
            config_path: tool.config_path.clone(),
            expected_attach,
            format: tool.format.clone().unwrap_or_else(|| "json".to_string()),
            missing_attach,
            name: tool.name.clone(),
            observed_attach: observed,
            supports_mcp,
            undeclared_attach,
        });
    }
    clients.sort_by_key(|left| left.name.to_lowercase());
    McpWorkspace {
        clients,
        endpoint_keys: endpoint_keys.to_vec(),
        endpoint_status,
        endpoints: endpoints.to_vec(),
    }
}

struct SkillInventory {
    names: Vec<String>,
    meta: BTreeMap<String, SkillMeta>,
    nesting: BTreeMap<String, Vec<String>>,
    nested_meta: BTreeMap<String, SkillMeta>,
}

fn build_skills_snapshot(
    scan_result: &ScanResult,
    tools: &[EffectiveTool],
    detections: &BTreeMap<String, InstallDetection>,
    unified_dir: &str,
    inventory: &SkillInventory,
    link_forms: &BTreeMap<String, SkillLinkForm>,
    native_disabled: &BTreeMap<String, BTreeSet<String>>,
) -> SkillsSnapshot {
    let mut clients_states = Vec::new();
    for tool in tools {
        if tool.non_agent {
            continue;
        }
        let key = normalized_name(&tool.name);
        let detection = detections.get(&key).cloned().unwrap_or_default();
        if detection.install_state == "none" {
            continue;
        }
        if !client_has_skills_paths(scan_result, tool, &key) {
            continue;
        }
        let disabled = native_disabled.get(&key);
        let mut states = BTreeMap::new();
        for skill in &inventory.names {
            let enabled = scan_result.skills.iter().any(|row| {
                row.name == *skill
                    && row
                        .enabled_clients
                        .iter()
                        .any(|client| normalized_name(client) == key)
            });
            let state = if enabled && !disabled.is_some_and(|set| set.contains(skill)) {
                "enabled"
            } else {
                "disabled"
            };
            states.insert(skill.clone(), state.to_string());
        }
        let form = link_forms
            .get(&key)
            .copied()
            .unwrap_or_else(|| infer_skill_link_form(tool, scan_result, key.as_str()));
        clients_states.push(ClientSkillState {
            name: tool.name.clone(),
            skill_link_form: form,
            states,
        });
    }
    clients_states.sort_by_key(|left| left.name.to_lowercase());

    SkillsSnapshot {
        clients_states,
        nested_meta: inventory.nested_meta.clone(),
        skill_count: inventory.names.len(),
        skill_meta: inventory.meta.clone(),
        skill_nesting: inventory.nesting.clone(),
        skills: inventory.names.clone(),
        unified_dir: unified_dir.to_string(),
    }
}

struct ClientSkillStats {
    dir_found: bool,
    enabled_count: usize,
    expanded_paths: Vec<String>,
    total: usize,
}

fn resolve_local_path(raw: &str, home_root: Option<&Path>) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "~"
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
        || trimmed.starts_with('%')
    {
        let home = home_root?;
        return Some(expand_registry_path(trimmed, home));
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        Some(path)
    } else {
        home_root.map(|home| home.join(path))
    }
}

fn abbreviate_home(path: &Path, home_root: Option<&Path>) -> String {
    if let Some(home) = home_root {
        if let Ok(rest) = path.strip_prefix(home) {
            if rest.as_os_str().is_empty() {
                return "~".to_string();
            }
            return format!("~/{}", rest.to_string_lossy().replace('\\', "/"));
        }
    }
    path.to_string_lossy().into_owned()
}

fn skill_meta_from_metadata(metadata: SkillMetadata) -> SkillMeta {
    SkillMeta {
        cli: metadata.cli,
        cli_basis: metadata.cli_basis,
        description: metadata.description,
        homepage: metadata.homepage,
        is_cli: metadata.is_cli,
        name: metadata.name,
        updated_at: metadata.updated_at,
        version: metadata.version,
    }
}

fn build_skill_meta(rows: &[SkillRow], home_root: Option<&Path>) -> BTreeMap<String, SkillMeta> {
    let mut meta = BTreeMap::new();
    for row in rows {
        let parsed = resolve_local_path(&row.path, home_root)
            .map(|directory| directory.join("SKILL.md"))
            .filter(|file| file.is_file())
            .map(|file| skill_meta_from_metadata(read_skill_metadata(&file)));
        let entry = parsed.unwrap_or_else(|| SkillMeta {
            cli: String::new(),
            cli_basis: String::new(),
            description: row.description.clone().unwrap_or_default(),
            homepage: String::new(),
            is_cli: false,
            name: row.name.clone(),
            updated_at: None,
            version: None,
        });
        meta.insert(row.name.clone(), entry);
    }
    meta
}

fn build_skill_nesting(
    unified_dir: &str,
    home_root: Option<&Path>,
) -> BTreeMap<String, Vec<String>> {
    let Some(unified_path) = resolve_local_path(unified_dir, home_root) else {
        return BTreeMap::new();
    };
    if !unified_path.is_dir() {
        return BTreeMap::new();
    }
    scan_skill_nesting(&unified_path)
}

fn build_nested_meta(
    unified_dir: &str,
    home_root: Option<&Path>,
    nesting: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, SkillMeta> {
    let Some(unified_path) = resolve_local_path(unified_dir, home_root) else {
        return BTreeMap::new();
    };
    if !unified_path.is_dir() || nesting.is_empty() {
        return BTreeMap::new();
    }
    read_nested_meta(&unified_path, nesting)
        .into_iter()
        .map(|(key, metadata)| (key, skill_meta_from_metadata(metadata)))
        .collect()
}

fn client_skill_stats(
    tool: &EffectiveTool,
    scan_result: &ScanResult,
    skill_names: &[String],
    home_root: Option<&Path>,
    native_disabled: &BTreeMap<String, BTreeSet<String>>,
) -> ClientSkillStats {
    let key = normalized_name(&tool.name);
    let mut raw_paths = tool.skills_paths.clone();
    if raw_paths.is_empty() {
        if let Some(client) = scan_result
            .clients
            .iter()
            .find(|client| normalized_name(&client.name) == key)
        {
            raw_paths = client.skills_paths.clone();
        }
    }
    let expanded: Vec<PathBuf> = raw_paths
        .iter()
        .filter_map(|raw| resolve_local_path(raw, home_root))
        .collect();
    let expanded_paths: Vec<String> = expanded
        .iter()
        .map(|path| abbreviate_home(path, home_root))
        .collect();
    let dir_found = expanded.iter().any(|path| {
        fs::symlink_metadata(path)
            .map(|metadata| metadata.is_dir() || is_link_like(&metadata))
            .unwrap_or(false)
    });
    if !dir_found {
        return ClientSkillStats {
            dir_found: false,
            enabled_count: 0,
            expanded_paths,
            total: 0,
        };
    }
    let disabled = native_disabled.get(&key);
    let enabled_count = skill_names
        .iter()
        .filter(|skill| {
            let enabled = scan_result.skills.iter().any(|row| {
                row.name == **skill
                    && row
                        .enabled_clients
                        .iter()
                        .any(|client| normalized_name(client) == key)
            });
            enabled && !disabled.is_some_and(|set| set.contains(skill.as_str()))
        })
        .count();
    ClientSkillStats {
        dir_found: true,
        enabled_count,
        expanded_paths,
        total: skill_names.len(),
    }
}

fn resolved_attach(tool: &EffectiveTool, endpoint_keys: &[String]) -> Vec<String> {
    let mut attach = if tool.auto_configurable() {
        if tool.has_explicit_attach {
            tool.mcp_attach.clone()
        } else {
            endpoint_keys.to_vec()
        }
    } else {
        Vec::new()
    };
    let mut seen = BTreeSet::new();
    attach.retain(|key| !key.is_empty() && seen.insert(key.clone()));
    attach
}

fn infer_skill_link_form(
    tool: &EffectiveTool,
    scan_result: &ScanResult,
    key: &str,
) -> SkillLinkForm {
    if !client_has_skills_paths(scan_result, tool, key) {
        return SkillLinkForm::NotApplicable;
    }
    let unique_paths: BTreeSet<&str> = tool.skills_paths.iter().map(String::as_str).collect();
    if unique_paths.len() > 1 {
        return SkillLinkForm::Mixed;
    }
    if scan_result.skills.is_empty() {
        return SkillLinkForm::PerSkill;
    }
    let relevant: Vec<&str> = scan_result
        .skills
        .iter()
        .filter(|row| {
            row.enabled_clients
                .iter()
                .any(|client| normalized_name(client) == key)
        })
        .map(|row| row.link_state.as_str())
        .collect();
    let states: Vec<&str> = if relevant.is_empty() {
        scan_result
            .skills
            .iter()
            .map(|row| row.link_state.as_str())
            .collect()
    } else {
        relevant
    };
    let forms: Vec<SkillLinkForm> = states
        .iter()
        .map(|state| match *state {
            "root" => SkillLinkForm::Root,
            "per_skill" | "correct" | "skipped" => SkillLinkForm::PerSkill,
            "mixed" => SkillLinkForm::Mixed,
            "unknown" => SkillLinkForm::Unknown,
            _ => SkillLinkForm::Unknown,
        })
        .fold(Vec::new(), |mut forms, form| {
            if !forms.contains(&form) {
                forms.push(form);
            }
            forms
        });
    if forms.len() > 1 {
        SkillLinkForm::Mixed
    } else {
        forms.first().copied().unwrap_or(SkillLinkForm::Unknown)
    }
}

fn client_has_skills_paths(scan_result: &ScanResult, tool: &EffectiveTool, key: &str) -> bool {
    if !tool.skills_paths.is_empty() {
        return true;
    }
    scan_result
        .clients
        .iter()
        .any(|client| normalized_name(&client.name) == key && !client.skills_paths.is_empty())
}

fn build_settings_view(
    config: &serde_json::Value,
    active_profile: &str,
    unified_dir: &str,
) -> Result<SettingsView, AppError> {
    let settings_section = config
        .get("settings")
        .and_then(serde_json::Value::as_object);
    let auto_discover = match config.get("auto_discover") {
        Some(serde_json::Value::Object(object)) => object
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        Some(serde_json::Value::Bool(flag)) => *flag,
        _ => false,
    };
    let patrol = config.get("patrol").and_then(serde_json::Value::as_object);
    let patrol_enabled = settings_section
        .and_then(|value| value.get("patrol_enabled"))
        .and_then(serde_json::Value::as_bool)
        .or_else(|| {
            config
                .get("patrol_enabled")
                .and_then(serde_json::Value::as_bool)
        })
        .or_else(|| {
            patrol
                .and_then(|value| value.get("enabled"))
                .and_then(serde_json::Value::as_bool)
        })
        .unwrap_or(false);
    let patrol_interval_minutes = settings_section
        .and_then(|value| value.get("patrol_interval_minutes"))
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            config
                .get("patrol_interval_minutes")
                .and_then(serde_json::Value::as_u64)
        })
        .or_else(|| {
            patrol
                .and_then(|value| value.get("interval_minutes"))
                .and_then(serde_json::Value::as_u64)
        })
        .unwrap_or(15) as u32;
    let language = sms_config::locale::read_setting(config).to_string();
    let skill_usage_auto_refresh = settings_section
        .and_then(|value| value.get("skill_usage_auto_refresh"))
        .and_then(serde_json::Value::as_bool)
        .or_else(|| {
            config
                .get("skill_usage_auto_refresh")
                .and_then(serde_json::Value::as_bool)
        })
        .unwrap_or(false);
    let tool_paths = parse_tool_paths(
        settings_section
            .and_then(|value| value.get("tool_paths"))
            .or_else(|| config.get("tool_paths")),
    );
    let base = serde_json::json!({
        "active_profile": active_profile,
        "auto_discover": auto_discover,
        "language": language,
        "patrol_enabled": patrol_enabled,
        "patrol_interval_minutes": patrol_interval_minutes,
        "skill_usage_auto_refresh": skill_usage_auto_refresh,
        "tool_paths": tool_paths,
        "unified_skills_dir": unified_dir,
    });
    let github_token_candidates = [
        serde_json::json!("missing"),
        serde_json::json!({
            "backend": "file",
            "configured": false,
            "exists": false,
            "permissions_ok": null,
            "resolution_state": "missing",
            "source": "file",
            "updated_at": null,
        }),
        serde_json::Value::Null,
    ];
    for candidate in github_token_candidates {
        let mut value = base.clone();
        if let Some(object) = value.as_object_mut() {
            object.insert("github_token".to_string(), candidate);
        }
        if let Ok(settings) = serde_json::from_value::<SettingsView>(value) {
            return Ok(settings);
        }
    }
    Err(AppError::new(
        ErrorCode::ConfigError,
        "cannot construct settings snapshot",
    ))
}

fn parse_tool_paths(
    value: Option<&serde_json::Value>,
) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    let Some(object) = value.and_then(serde_json::Value::as_object) else {
        return result;
    };
    for (client, fields) in object {
        let Some(fields) = fields.as_object() else {
            continue;
        };
        let mut mapped = BTreeMap::new();
        for (field, value) in fields {
            if let Some(text) = value.as_str() {
                mapped.insert(field.clone(), text.to_string());
            }
        }
        result.insert(client.clone(), mapped);
    }
    result
}

fn parse_endpoints(config: &serde_json::Value) -> Result<Vec<EndpointRecord>, AppError> {
    let mut records = Vec::new();
    if let Some(profiles_value) = config.get("profiles") {
        if !profiles_value.is_null() {
            if let Some(profiles) = profiles_value.as_object() {
                for (key, profile) in profiles {
                    let Some(profile) = profile.as_object() else {
                        continue;
                    };
                    records.push(endpoint_from_profile(key, profile));
                }
                records.sort_by(|left, right| left.key.cmp(&right.key));
                return Ok(records);
            }
            if profiles_value
                .as_array()
                .is_some_and(|profiles| profiles.is_empty())
            {
                return Ok(records);
            }
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "'profiles:' must be a mapping",
            ));
        }
    }
    if let Some(profile) = config
        .get("unified_mcp")
        .and_then(serde_json::Value::as_object)
    {
        let key = legacy_profile_key(profile);
        records.push(endpoint_from_profile(&key, profile));
    }
    Ok(records)
}

fn legacy_profile_key(profile: &serde_json::Map<String, serde_json::Value>) -> String {
    profile
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("default")
        .to_string()
}

fn endpoint_from_profile(
    key: &str,
    profile: &serde_json::Map<String, serde_json::Value>,
) -> EndpointRecord {
    EndpointRecord {
        args: string_list(profile.get("args")),
        auth_mode: profile
            .get("auth_mode")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("none")
            .to_string(),
        auth_ref: profile
            .get("auth_ref")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        command: profile
            .get("command")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        key: key.to_string(),
        legacy_names: string_list(profile.get("legacy_names")),
        mcp_attach: string_list(profile.get("mcp_attach")),
        name: profile
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(key)
            .to_string(),
        required_yaml: profile
            .get("required_yaml")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        transport: profile
            .get("transport")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("streamable-http")
            .to_string(),
        url: profile
            .get("url")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    }
}

fn string_list(value: Option<&serde_json::Value>) -> Vec<String> {
    match value {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .filter(|value| !value.trim().is_empty())
            .collect(),
        Some(serde_json::Value::String(text)) if !text.trim().is_empty() => vec![text.clone()],
        _ => Vec::new(),
    }
}
