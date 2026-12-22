use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sms_config::bootstrap::InstallDetection;
use sms_config::registry::normalized_name;
use sms_contracts::cleanup::{ScanResult, SkillLinkForm};
use sms_contracts::{AppError, ErrorCode};
use sms_mcp::ProbeResult;
use sms_skills::links::SkillStateDrift;

use crate::dashboard_states::classify_flags;
use crate::discovery::{self, EffectiveTool};

pub const CAPABILITY_DISPLAY_NAMES: [(&str, &str); 3] = [
    ("hermes_memory", "Hermes memory"),
    ("tdai", "TDAI"),
    ("hermes", "Hermes"),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CombinedProbe {
    pub error: String,
    pub initialize_ok: bool,
    pub tool_names: Vec<String>,
    pub tools_list_ok: bool,
}

impl From<&ProbeResult> for CombinedProbe {
    fn from(probe: &ProbeResult) -> Self {
        Self {
            error: probe.error.clone(),
            initialize_ok: probe.initialize_ok,
            tool_names: probe.tool_names.clone(),
            tools_list_ok: probe.tools_list_ok,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombinedRecord {
    pub name: String,
    pub installed: bool,
    pub install_state: String,
    pub install_evidence: Vec<String>,
    pub skills_compliant: bool,
    pub mcp_configured: bool,
    pub configured_url: Option<String>,
    pub mcp_initialize_ok: bool,
    pub mcp_tools_list_ok: bool,
    pub capabilities: BTreeMap<String, bool>,
    pub legacy_channels: Vec<String>,
    pub skill_states: BTreeMap<String, String>,
    pub skills_enabled_count: usize,
    pub skills_total: usize,
    pub skill_link_form: SkillLinkForm,
    pub native_disabled_skills: Vec<String>,
    pub state: String,
    #[serde(default)]
    pub app_paths: Vec<String>,
    #[serde(default)]
    pub cli_paths: Vec<String>,
    #[serde(default)]
    pub config_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnmanagedClient {
    pub name: String,
    pub paths: Vec<String>,
    pub skills_compliant: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CombinedSummary {
    pub attach_filter_applied: bool,
    pub full_capabilities: usize,
    pub installed: usize,
    pub legacy_channels: usize,
    pub mcp_configured: usize,
    pub mcp_connected: usize,
    pub skill_state_consistent: bool,
    pub skills_compliant: usize,
    pub unmanaged_mcp: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombinedAuditResult {
    pub capability_groups: Vec<String>,
    pub endpoint: String,
    pub ok: bool,
    pub probe: CombinedProbe,
    pub profile: String,
    pub records: Vec<CombinedRecord>,
    pub skill_state_drift: Vec<SkillStateDrift>,
    pub summary: CombinedSummary,
    pub unmanaged: Vec<UnmanagedClient>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CapabilityGroup {
    pub name: String,
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EndpointProfile {
    pub args: Vec<String>,
    pub command: Option<String>,
    pub key: String,
    pub legacy_names: Vec<String>,
    pub name: String,
    pub required_capabilities: Vec<CapabilityGroup>,
    pub transport: String,
    pub unified_name: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpInspection {
    pub configured_url: Option<String>,
    pub legacy_channels: Vec<String>,
    pub mcp_configured: bool,
    pub observed_attach: Vec<String>,
}

pub trait McpInspector: Send + Sync {
    fn inspect(&self, tool: &EffectiveTool, endpoint: &EndpointProfile) -> McpInspection;
}

#[derive(Debug, Default)]
pub struct NoMcpInspector;

impl McpInspector for NoMcpInspector {
    fn inspect(&self, _tool: &EffectiveTool, _endpoint: &EndpointProfile) -> McpInspection {
        McpInspection::default()
    }
}

#[derive(Debug, Default)]
pub struct MapMcpInspector {
    inspections: BTreeMap<String, McpInspection>,
}

impl MapMcpInspector {
    pub fn new(inspections: BTreeMap<String, McpInspection>) -> Self {
        let normalized = inspections
            .into_iter()
            .map(|(name, inspection)| (normalized_name(&name), inspection))
            .collect();
        Self {
            inspections: normalized,
        }
    }

    pub fn insert(&mut self, name: impl AsRef<str>, inspection: McpInspection) {
        self.inspections
            .insert(normalized_name(name.as_ref()), inspection);
    }
}

impl McpInspector for MapMcpInspector {
    fn inspect(&self, tool: &EffectiveTool, _endpoint: &EndpointProfile) -> McpInspection {
        self.inspections
            .get(&normalized_name(&tool.name))
            .cloned()
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CombinedCheckOptions {
    pub endpoint_key: Option<String>,
    pub live_probe: bool,
    pub profile: Option<String>,
    pub strict_skill_state: bool,
}

pub struct CombinedCheckInput<'a> {
    pub config: &'a serde_json::Value,
    pub discovered_tools: &'a [serde_json::Value],
    pub scan_result: &'a ScanResult,
    pub install_detections: &'a BTreeMap<String, InstallDetection>,
    pub inspector: &'a dyn McpInspector,
    pub probe: Option<&'a ProbeResult>,
    pub options: CombinedCheckOptions,
    pub unmanaged_exempt: &'a [String],
    pub observed_attach: &'a BTreeMap<String, Vec<String>>,
    pub skill_link_forms: &'a BTreeMap<String, SkillLinkForm>,
    pub skills_compliance: &'a BTreeMap<String, bool>,
    pub native_disabled: &'a BTreeMap<String, BTreeSet<String>>,
}

pub fn check_agents(input: CombinedCheckInput<'_>) -> Result<CombinedAuditResult, AppError> {
    let endpoint = resolve_endpoint_profile(
        input.config,
        input.options.endpoint_key.as_deref(),
        input.options.profile.as_deref(),
    )?;
    let effective = discovery::effective_tools(input.config, input.discovered_tools);
    validate_attachment(input.config, &effective)?;

    let trunk_names: BTreeSet<String> = input
        .config
        .get("mcp_tools")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(normalized_name)
        })
        .collect();
    let explicit_attach_declared = input
        .config
        .get("mcp_tools")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .any(|entry| {
            entry
                .get("mcp_attach")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|items| !items.is_empty())
        });
    let attach_filter_applied = explicit_attach_declared
        && input
            .options
            .endpoint_key
            .as_deref()
            .is_some_and(|key| !key.trim().is_empty());
    let tools: Vec<EffectiveTool> = if attach_filter_applied {
        let endpoint_key = input.options.endpoint_key.as_deref().unwrap_or_default();
        let attached: BTreeSet<String> = effective
            .iter()
            .filter(|tool| {
                if tool.has_explicit_attach {
                    tool.mcp_attach.iter().any(|key| key == endpoint_key)
                } else {
                    trunk_names.contains(&normalized_name(&tool.name))
                }
            })
            .map(|tool| normalized_name(&tool.name))
            .collect();
        effective
            .iter()
            .filter(|tool| attached.contains(&normalized_name(&tool.name)))
            .cloned()
            .collect()
    } else {
        effective.clone()
    };

    let capability_groups: Vec<String> = endpoint
        .required_capabilities
        .iter()
        .map(|group| group.name.clone())
        .collect();
    let probe_for_records = input
        .probe
        .filter(|_| input.options.live_probe)
        .cloned()
        .unwrap_or_else(ProbeResult::not_probed);

    let mut records = Vec::new();
    for tool in &tools {
        let key = normalized_name(&tool.name);
        let detection = input
            .install_detections
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let inspection = input.inspector.inspect(tool, &endpoint);
        let probe_active = input.options.live_probe && inspection.mcp_configured;
        let capabilities: BTreeMap<String, bool> = endpoint
            .required_capabilities
            .iter()
            .map(|group| {
                let available =
                    probe_active && has_group(&probe_for_records.tool_names, &group.tools);
                (group.name.clone(), available)
            })
            .collect();
        let skill_states = skill_states_for(&key, input.scan_result, input.native_disabled);
        let skills_enabled_count = skill_states
            .values()
            .filter(|state| state.as_str() == "enabled")
            .count();
        let skills_total = skill_states.len();
        let native_disabled_skills =
            native_disabled_for(&key, input.scan_result, input.native_disabled);
        let skills_compliant = input
            .skills_compliance
            .get(&key)
            .copied()
            .unwrap_or_else(|| skills_compliant(&tool.name, input.scan_result));
        let skill_link_form = input
            .skill_link_forms
            .get(&key)
            .copied()
            .unwrap_or_else(|| {
                combined_skill_link_form(input.scan_result, &key, &tool.skills_paths)
            });
        let legacy_channels = sorted_unique(inspection.legacy_channels.clone());
        let state = classify_flags(
            detection.installed,
            skills_compliant,
            inspection.mcp_configured,
            &legacy_channels,
        )
        .to_string();
        let configured_url = inspection.configured_url.or_else(|| {
            inspection
                .mcp_configured
                .then(|| endpoint.url.clone())
                .filter(|url| !url.is_empty())
        });
        let install_evidence = install_evidence(&detection);
        records.push(CombinedRecord {
            name: tool.name.clone(),
            installed: detection.installed,
            install_state: detection.install_state.clone(),
            install_evidence,
            skills_compliant,
            mcp_configured: inspection.mcp_configured,
            configured_url,
            mcp_initialize_ok: probe_active && probe_for_records.initialize_ok,
            mcp_tools_list_ok: probe_active && probe_for_records.tools_list_ok,
            capabilities,
            legacy_channels,
            skill_states,
            skills_enabled_count,
            skills_total,
            skill_link_form,
            native_disabled_skills,
            state,
            app_paths: detection.app_paths.clone(),
            cli_paths: detection.cli_paths.clone(),
            config_paths: detection.config_paths.clone(),
        });
    }
    records.sort_by(|left, right| {
        left.installed
            .cmp(&right.installed)
            .reverse()
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });

    let unmanaged = unmanaged_installed_clients_with(
        &effective,
        input.scan_result,
        input.install_detections,
        input.unmanaged_exempt,
        input.skills_compliance,
    );
    let audit_inputs: Vec<(String, bool, BTreeMap<String, String>)> = records
        .iter()
        .map(|record| {
            (
                record.name.clone(),
                record.installed,
                record.skill_states.clone(),
            )
        })
        .collect();
    let skill_audit = sms_skills::audit_skill_states(&audit_inputs);

    let summary = summarize(
        &records,
        &unmanaged,
        &capability_groups,
        attach_filter_applied,
        skill_audit.skill_state_consistent,
    );
    let probe = if input.options.live_probe {
        input
            .probe
            .map(CombinedProbe::from)
            .unwrap_or_else(|| CombinedProbe::from(&ProbeResult::not_probed()))
    } else {
        CombinedProbe::from(&ProbeResult::not_probed())
    };
    let mut result = CombinedAuditResult {
        capability_groups,
        endpoint: endpoint.url,
        ok: true,
        probe,
        profile: input
            .options
            .profile
            .clone()
            .filter(|profile| !profile.is_empty())
            .unwrap_or(endpoint.key),
        records,
        skill_state_drift: skill_audit.skill_state_drift,
        summary,
        unmanaged,
    };
    result.ok = result_ok_with_strict(&result, input.options.strict_skill_state);
    Ok(result)
}

pub fn result_ok(result: &CombinedAuditResult) -> bool {
    result_ok_with_strict(result, false)
}

pub fn result_ok_with_strict(result: &CombinedAuditResult, strict_skill_state: bool) -> bool {
    for record in &result.records {
        if !record.installed {
            continue;
        }
        if !record.skills_compliant || !record.mcp_configured {
            return false;
        }
        if !record.legacy_channels.is_empty() {
            return false;
        }
    }
    if !result.unmanaged.is_empty() {
        return false;
    }
    if strict_skill_state && !result.summary.skill_state_consistent {
        return false;
    }
    true
}

pub fn skills_compliant(name: &str, scan_result: &ScanResult) -> bool {
    let key = normalized_name(name);
    let Some(client) = scan_result
        .clients
        .iter()
        .find(|client| normalized_name(&client.name) == key)
    else {
        return false;
    };
    if client.skills_paths.is_empty() {
        return false;
    }
    !scan_result.skills.iter().any(|row| {
        row.enabled_clients
            .iter()
            .any(|client| normalized_name(client) == key)
            && matches!(
                row.link_state.as_str(),
                "missing" | "real_dir" | "wrong_link" | "broken_link"
            )
    })
}

pub fn has_group(tool_names: &[String], required: &[String]) -> bool {
    !required.is_empty()
        && required
            .iter()
            .all(|name| tool_names.iter().any(|tool| tool == name))
}

pub fn prefer_url_entry(
    existing: Option<serde_json::Value>,
    incoming: Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    let existing_url = entry_url(existing.as_ref());
    let incoming_url = entry_url(incoming.as_ref());
    match (existing_url, incoming_url) {
        (None, Some(_)) => incoming,
        _ => existing.or(incoming),
    }
}

pub fn unmanaged_installed_clients(
    managed_tools: &[EffectiveTool],
    scan_result: &ScanResult,
    install_detections: Option<&BTreeMap<String, InstallDetection>>,
    exempt: &[String],
) -> Vec<UnmanagedClient> {
    let empty_detections = BTreeMap::new();
    let empty_compliance = BTreeMap::new();
    unmanaged_installed_clients_with(
        managed_tools,
        scan_result,
        install_detections.unwrap_or(&empty_detections),
        exempt,
        &empty_compliance,
    )
}

pub fn resolve_endpoint_profile(
    config: &serde_json::Value,
    endpoint_key: Option<&str>,
    profile_name: Option<&str>,
) -> Result<EndpointProfile, AppError> {
    if let Some(schema_version) = config.get("schema_version") {
        if !matches!(schema_version.as_u64(), Some(1) | Some(2)) {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                format!("unsupported schema_version {schema_version}"),
            ));
        }
    }
    let explicit_key = endpoint_key.filter(|key| !key.trim().is_empty());
    let profile_name = profile_name.filter(|name| !name.trim().is_empty());
    if let Some(profiles_value) = config.get("profiles") {
        if !profiles_value.is_null() {
            let profiles = profiles_value
                .as_object()
                .filter(|profiles| !profiles.is_empty());
            let Some(profiles) = profiles else {
                return Err(AppError::new(
                    ErrorCode::ConfigError,
                    "'profiles:' must be a non-empty mapping",
                ));
            };
            if let Some(key) = explicit_key {
                let Some(profile) = profiles.get(key).and_then(|value| value.as_object()) else {
                    return Err(AppError::new(
                        ErrorCode::ConfigError,
                        format!("unknown endpoint profile: {key}"),
                    ));
                };
                return Ok(profile_from_object(key, profile, profile_name));
            }
            if let Some(name) = profile_name {
                if let Some(profile) = profiles.get(name).and_then(|value| value.as_object()) {
                    return Ok(profile_from_object(name, profile, Some(name)));
                }
                if let Some((key, profile)) = profiles.iter().find_map(|(key, value)| {
                    let profile = value.as_object()?;
                    (profile
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|candidate| candidate == name))
                    .then_some((key, profile))
                }) {
                    return Ok(profile_from_object(key, profile, Some(name)));
                }
                return Err(AppError::new(
                    ErrorCode::ConfigError,
                    format!("unknown endpoint profile: {name}"),
                ));
            }
            let selected_key = if let Some(active) = config
                .get("active_profile")
                .and_then(serde_json::Value::as_str)
                .filter(|active| !active.trim().is_empty())
            {
                active.to_string()
            } else if let Some((key, _)) = profiles.iter().next() {
                key.clone()
            } else {
                "default".to_string()
            };
            if let Some(profile) = profiles
                .get(&selected_key)
                .and_then(|value| value.as_object())
            {
                return Ok(profile_from_object(&selected_key, profile, None));
            }
            return Err(AppError::new(
                ErrorCode::ConfigError,
                format!("unknown endpoint profile: {selected_key}"),
            ));
        }
    }
    if let Some(profile) = config
        .get("unified_mcp")
        .and_then(serde_json::Value::as_object)
    {
        let key = explicit_key
            .map(str::to_string)
            .unwrap_or_else(|| legacy_profile_key(profile));
        return Ok(profile_from_object(&key, profile, profile_name));
    }
    Err(AppError::new(
        ErrorCode::ConfigError,
        "no endpoint profile configured",
    ))
}

fn profile_from_object(
    key: &str,
    profile: &serde_json::Map<String, serde_json::Value>,
    profile_name: Option<&str>,
) -> EndpointProfile {
    let required_capabilities = profile
        .get("required_capabilities")
        .and_then(serde_json::Value::as_object)
        .map(|groups| {
            groups
                .iter()
                .filter(|(name, _)| name.as_str() != "extends")
                .filter_map(|(name, value)| {
                    let tools = string_list(Some(value));
                    (!tools.is_empty()).then(|| CapabilityGroup {
                        name: name.clone(),
                        tools,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    EndpointProfile {
        args: string_list(profile.get("args")),
        command: profile
            .get("command")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        key: key.to_string(),
        legacy_names: string_list(profile.get("legacy_names")),
        name: profile_name
            .map(str::to_string)
            .or_else(|| {
                profile
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| key.to_string()),
        required_capabilities,
        transport: profile
            .get("transport")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("streamable-http")
            .to_string(),
        unified_name: profile
            .get("unified_name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        url: profile
            .get("url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
    }
}

pub(crate) fn validate_attachment(
    config: &serde_json::Value,
    tools: &[EffectiveTool],
) -> Result<(), AppError> {
    let available = available_endpoint_keys(config)?;
    for field in ["mcp_tools", "tools"] {
        for entry in config
            .get(field)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(raw_attach) = entry.get("mcp_attach") else {
                continue;
            };
            if raw_attach.is_null() {
                continue;
            }
            let Some(items) = raw_attach.as_array() else {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("client 'mcp_attach' must be a list of endpoint keys ({field})"),
                ));
            };
            let name = entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            for item in items {
                let Some(key) = item.as_str() else {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        format!("client {name:?} has a non-string mcp_attach entry"),
                    ));
                };
                if !available.contains(key) {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        format!("client {name:?} references unknown endpoint {key:?}"),
                    ));
                }
            }
        }
    }
    for tool in tools {
        if let Some(raw_attach) = tool.raw.get("mcp_attach") {
            if !raw_attach.is_null() && !raw_attach.is_array() {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("client {:?} mcp_attach must be a list", tool.name),
                ));
            }
        }
        if !tool.has_explicit_attach {
            continue;
        }
        for key in &tool.mcp_attach {
            if !available.contains(key) {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "client {:?} references unknown endpoint {:?}",
                        tool.name, key
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn available_endpoint_keys(config: &serde_json::Value) -> Result<BTreeSet<String>, AppError> {
    if let Some(profiles_value) = config.get("profiles") {
        if !profiles_value.is_null() {
            if let Some(profiles) = profiles_value.as_object() {
                return Ok(profiles
                    .iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(key, _)| key.clone())
                    .collect());
            }
            if profiles_value
                .as_array()
                .is_some_and(|profiles| profiles.is_empty())
            {
                return Ok(BTreeSet::new());
            }
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "'profiles:' must be a mapping",
            ));
        }
    }
    let mut keys = BTreeSet::new();
    if let Some(profile) = config
        .get("unified_mcp")
        .and_then(serde_json::Value::as_object)
    {
        keys.insert(legacy_profile_key(profile));
    }
    Ok(keys)
}

fn legacy_profile_key(profile: &serde_json::Map<String, serde_json::Value>) -> String {
    profile
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("default")
        .to_string()
}

fn skill_states_for(
    key: &str,
    scan_result: &ScanResult,
    native_disabled: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, String> {
    let disabled = native_disabled.get(key);
    let mut states = BTreeMap::new();
    for row in &scan_result.skills {
        let enabled = row
            .enabled_clients
            .iter()
            .any(|client| normalized_name(client) == key);
        let is_disabled = disabled.is_some_and(|set| set.contains(&row.name));
        states.insert(
            row.name.clone(),
            if enabled && !is_disabled {
                "enabled"
            } else {
                "disabled"
            }
            .to_string(),
        );
    }
    states
}

fn native_disabled_for(
    key: &str,
    scan_result: &ScanResult,
    native_disabled: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<String> {
    let Some(disabled) = native_disabled.get(key) else {
        return Vec::new();
    };
    let skill_names: BTreeSet<&str> = scan_result
        .skills
        .iter()
        .map(|row| row.name.as_str())
        .collect();
    disabled
        .iter()
        .filter(|skill| skill_names.contains(skill.as_str()))
        .cloned()
        .collect()
}

fn combined_skill_link_form(
    scan_result: &ScanResult,
    key: &str,
    skills_paths: &[String],
) -> SkillLinkForm {
    if skills_paths.is_empty() {
        return SkillLinkForm::Mixed;
    }
    let unique_paths: BTreeSet<&str> = skills_paths.iter().map(String::as_str).collect();
    if unique_paths.len() > 1 {
        return SkillLinkForm::Mixed;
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
    let states = if relevant.is_empty() {
        scan_result
            .skills
            .iter()
            .map(|row| row.link_state.as_str())
            .collect()
    } else {
        relevant
    };
    let forms: Vec<SkillLinkForm> = states
        .into_iter()
        .map(|state| match state {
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

fn unmanaged_installed_clients_with(
    managed_tools: &[EffectiveTool],
    scan_result: &ScanResult,
    install_detections: &BTreeMap<String, InstallDetection>,
    exempt: &[String],
    skills_compliance: &BTreeMap<String, bool>,
) -> Vec<UnmanagedClient> {
    let mut managed = BTreeSet::new();
    for tool in managed_tools {
        managed.insert(normalized_name(&tool.name));
        for alias in &tool.aliases {
            managed.insert(normalized_name(alias));
        }
    }
    let exempt: BTreeSet<String> = exempt.iter().map(|name| normalized_name(name)).collect();
    let mut unmanaged: BTreeMap<String, UnmanagedClient> = BTreeMap::new();
    for client in &scan_result.clients {
        let key = normalized_name(&client.name);
        if managed.contains(&key) || exempt.contains(&key) {
            continue;
        }
        let detection = install_detections
            .get(&key)
            .cloned()
            .unwrap_or_else(|| InstallDetection {
                installed: !client.skills_paths.is_empty(),
                install_state: if client.skills_paths.is_empty() {
                    "none".to_string()
                } else {
                    "installed".to_string()
                },
                app_paths: Vec::new(),
                cli_paths: Vec::new(),
                config_paths: client.config_path.iter().cloned().collect(),
            });
        if !detection.installed {
            continue;
        }
        let compliant = skills_compliance
            .get(&key)
            .copied()
            .unwrap_or_else(|| skills_compliant(&client.name, scan_result));
        let entry = unmanaged.entry(key).or_insert_with(|| UnmanagedClient {
            name: client.name.clone(),
            paths: Vec::new(),
            skills_compliant: true,
        });
        entry.skills_compliant &= compliant;
        entry.paths.extend(client.skills_paths.iter().cloned());
    }
    let mut values: Vec<UnmanagedClient> = unmanaged.into_values().collect();
    values.sort_by_key(|left| left.name.to_lowercase());
    values
}

fn summarize(
    records: &[CombinedRecord],
    unmanaged: &[UnmanagedClient],
    capability_groups: &[String],
    attach_filter_applied: bool,
    skill_state_consistent: bool,
) -> CombinedSummary {
    let installed: Vec<&CombinedRecord> =
        records.iter().filter(|record| record.installed).collect();
    CombinedSummary {
        attach_filter_applied,
        full_capabilities: installed
            .iter()
            .filter(|record| {
                record.mcp_configured
                    && capability_groups
                        .iter()
                        .all(|group| record.capabilities.get(group).copied().unwrap_or(false))
            })
            .count(),
        installed: installed.len(),
        legacy_channels: installed
            .iter()
            .filter(|record| !record.legacy_channels.is_empty())
            .count(),
        mcp_configured: installed
            .iter()
            .filter(|record| record.mcp_configured)
            .count(),
        mcp_connected: installed
            .iter()
            .filter(|record| {
                record.mcp_configured && record.mcp_initialize_ok && record.mcp_tools_list_ok
            })
            .count(),
        skill_state_consistent,
        skills_compliant: installed
            .iter()
            .filter(|record| record.skills_compliant)
            .count(),
        unmanaged_mcp: unmanaged.len(),
    }
}

fn install_evidence(detection: &InstallDetection) -> Vec<String> {
    let mut evidence = Vec::new();
    if !detection.app_paths.is_empty() {
        evidence.push("app".to_string());
    }
    if !detection.cli_paths.is_empty() {
        evidence.push("cli".to_string());
    }
    if !detection.config_paths.is_empty() {
        evidence.push("config".to_string());
    }
    evidence
}

fn entry_url(entry: Option<&serde_json::Value>) -> Option<String> {
    let entry = entry?.as_object()?;
    let raw = entry.get("url")?.as_str()?.trim();
    (!raw.is_empty()).then(|| raw.trim_end_matches('/').to_string())
}

fn sorted_unique(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values.dedup();
    values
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

pub fn format_combined_report(result: &CombinedAuditResult) -> String {
    let summary = &result.summary;
    let mut lines = vec![
        String::new(),
        "=".repeat(88),
        "  IDE/Agent Skills + Unified MCP Report".to_string(),
        "=".repeat(88),
        format!("  Endpoint: {}", result.endpoint),
        format!(
            "  Summary: installed={} skills={} configured={} connected={} full={} legacy={} unmanaged={}",
            summary.installed,
            summary.skills_compliant,
            summary.mcp_configured,
            summary.mcp_connected,
            summary.full_capabilities,
            summary.legacy_channels,
            summary.unmanaged_mcp
        ),
        "-".repeat(88),
    ];
    for record in &result.records {
        if !record.installed {
            continue;
        }
        let status = if record.mcp_tools_list_ok {
            "OK"
        } else if record.mcp_configured {
            "CONFIG"
        } else {
            "MISSING"
        };
        let legacy = if record.legacy_channels.is_empty() {
            "none".to_string()
        } else {
            record.legacy_channels.join(",")
        };
        lines.push(format!(
            "  {:<16} skills={:<5} mcp={:<7} legacy={}",
            record.name,
            bool_text(record.skills_compliant),
            status,
            legacy
        ));
    }
    for record in &result.unmanaged {
        lines.push(format!(
            "  {:<16} skills={:<5} mcp=UNMANAGED (no verified registry format)",
            record.name,
            bool_text(record.skills_compliant)
        ));
    }
    if !result.probe.error.is_empty() && result.probe.error != "not probed" {
        lines.push(format!("  Probe error: {}", result.probe.error));
    }
    lines.join("\n")
}

pub fn format_combined_markdown(result: &CombinedAuditResult) -> String {
    let summary = &result.summary;
    let mut lines = vec![
        "## IDE / Agent Unified MCP".to_string(),
        String::new(),
        format!("**Endpoint**: `{}`", result.endpoint),
        String::new(),
        format!(
            "Installed: **{}** · Skills compliant: **{}** · MCP configured: **{}** · Connected: **{}** · Full capabilities: **{}** · Legacy channels: **{}**",
            summary.installed,
            summary.skills_compliant,
            summary.mcp_configured,
            summary.mcp_connected,
            summary.full_capabilities,
            summary.legacy_channels
        ),
        format!("Unmanaged installed clients: **{}**", summary.unmanaged_mcp),
        String::new(),
    ];
    let display_groups: Vec<String> = result
        .capability_groups
        .iter()
        .map(|group| capability_display_name(group))
        .collect();
    let default_groups = result.capability_groups.len() == 3
        && result.capability_groups[0] == "hermes_memory"
        && result.capability_groups[1] == "tdai"
        && result.capability_groups[2] == "hermes";
    let header = if default_groups {
        "| Client | Installed | Skills | MCP configured | Initialize | Tools list | Hermes memory | TDAI | Hermes | Legacy channels |".to_string()
    } else if display_groups.is_empty() {
        "| Client | Installed | Skills | MCP configured | Initialize | Tools list | Legacy channels |".to_string()
    } else {
        format!(
            "| Client | Installed | Skills | MCP configured | Initialize | Tools list | {} | Legacy channels |",
            display_groups.join(" | ")
        )
    };
    lines.push(header);
    let columns = if default_groups {
        10
    } else {
        7 + result.capability_groups.len()
    };
    if default_groups {
        lines.push("|---|---:|---:|---:|---:|---:|---:|---:|---:|---|".to_string());
    } else {
        lines.push(format!("|{}", "---|".repeat(columns)));
    }
    for record in &result.records {
        let legacy = if record.legacy_channels.is_empty() {
            "none".to_string()
        } else {
            record.legacy_channels.join(", ")
        };
        let mut values = vec![
            record.name.clone(),
            bool_text(record.installed).to_string(),
            bool_text(record.skills_compliant).to_string(),
            bool_text(record.mcp_configured).to_string(),
            bool_text(record.mcp_initialize_ok).to_string(),
            bool_text(record.mcp_tools_list_ok).to_string(),
        ];
        for group in &result.capability_groups {
            values.push(
                bool_text(record.capabilities.get(group).copied().unwrap_or(false)).to_string(),
            );
        }
        values.push(legacy);
        lines.push(format!("| {} |", values.join(" | ")));
    }
    if !result.unmanaged.is_empty() {
        lines.push(String::new());
        lines.push("### Installed clients without verified MCP repair support".to_string());
        lines.push(String::new());
        for record in &result.unmanaged {
            lines.push(format!(
                "- `{}`: Skills compliant={}; MCP configuration was not modified.",
                record.name,
                bool_text(record.skills_compliant)
            ));
        }
    }
    if !result.probe.error.is_empty() && result.probe.error != "not probed" {
        lines.push(String::new());
        lines.push(format!("Probe error: `{}`", result.probe.error));
    }
    lines.join("\n")
}

pub fn capability_display_name(group: &str) -> String {
    if let Some((_, label)) = CAPABILITY_DISPLAY_NAMES
        .iter()
        .find(|(name, _)| *name == group)
    {
        return (*label).to_string();
    }
    group
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = first.to_uppercase().to_string();
                    word.push_str(&chars.as_str().to_lowercase());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn bool_text(value: bool) -> &'static str {
    if value {
        "True"
    } else {
        "False"
    }
}
