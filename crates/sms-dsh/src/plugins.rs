use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use sms_contracts::{
    AppError, DshPatchStats, DshPluginInfo, DshPluginsReport, DshProfileReport, DshSummary,
    ErrorCode,
};
use sms_foundation::paths::{is_link_like, AppPaths};
use sms_foundation::validate_npm_package_spec;

pub const BUILTIN_SCOPE: &str = "@deepseek-ai/";
pub const CORDIS_PATCH_FILE: &str = "cordis.patch.yml";
pub const NON_PROFILE_DIRS: &[&str] = &["node_modules", "__pycache__"];
pub const PROTECTED_PROFILES: &[&str] = &["desktop"];

pub(crate) fn is_protected_profile(name: &str) -> bool {
    PROTECTED_PROFILES
        .iter()
        .any(|protected| protected.eq_ignore_ascii_case(name))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DshPaths {
    dsh_home: PathBuf,
    profiles_dir: PathBuf,
    backup_dir: PathBuf,
    market_cache_path: PathBuf,
}

impl DshPaths {
    pub fn from_app_paths(paths: &AppPaths) -> Self {
        let dsh_home = paths
            .dsh_home_override()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| paths.user_home().join(".dsh"));
        Self::with_dsh_home(paths, dsh_home)
    }

    pub fn with_dsh_home(paths: &AppPaths, dsh_home: impl Into<PathBuf>) -> Self {
        let dsh_home = dsh_home.into();
        Self {
            profiles_dir: dsh_home.join("profiles"),
            dsh_home,
            backup_dir: paths.dsh_profile_backups_dir(),
            market_cache_path: paths.dsh_market_catalog_path(),
        }
    }

    pub fn dsh_home(&self) -> &Path {
        &self.dsh_home
    }

    pub fn profiles_dir(&self) -> &Path {
        &self.profiles_dir
    }

    pub fn backups_dir(&self) -> &Path {
        &self.backup_dir
    }

    pub fn market_cache_path(&self) -> &Path {
        &self.market_cache_path
    }

    pub fn profile_dir(&self, name: &str) -> Result<PathBuf, AppError> {
        crate::profile::validate_profile_name(name)?;
        Ok(self.profiles_dir.join(name))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginKind {
    Builtin,
    Local,
    Registry,
}

impl PluginKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Local => "local",
            Self::Registry => "registry",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginState {
    Enabled,
    Installed,
    Broken,
}

impl PluginState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Installed => "installed",
            Self::Broken => "broken",
        }
    }
}

pub fn classify_plugin(
    name: &str,
    spec: Option<&str>,
    enabled: bool,
    version: Option<&str>,
) -> (PluginKind, PluginState) {
    let kind = if name.starts_with(BUILTIN_SCOPE) {
        PluginKind::Builtin
    } else if spec.is_some_and(|value| value.starts_with("link:")) {
        PluginKind::Local
    } else {
        PluginKind::Registry
    };
    let state = if version.is_none() && kind != PluginKind::Builtin {
        PluginState::Broken
    } else if enabled {
        PluginState::Enabled
    } else {
        PluginState::Installed
    };
    (kind, state)
}

/// Count patch structure only. Config values are never retained or returned.
pub fn patch_stats(path: &Path) -> DshPatchStats {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => {
            return DshPatchStats {
                entries: 0,
                has_secrets: false,
                layers: 0,
                redacted: true,
            };
        }
    };
    let mut entries = 0_usize;
    let mut layers = 0_usize;
    let mut current_layer_has_content = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "---" {
            if current_layer_has_content {
                layers += 1;
            }
            current_layer_has_content = false;
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        current_layer_has_content = true;
        if line.starts_with("- ") {
            entries += 1;
        }
    }
    if current_layer_has_content {
        layers += 1;
    }
    let has_secrets = contains_sensitive_content(&text);
    DshPatchStats {
        entries,
        has_secrets,
        layers,
        redacted: true,
    }
}

fn read_json_object(path: &Path) -> Option<serde_json::Map<String, Value>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if is_link_like(&metadata) || !metadata.is_file() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    match serde_json::from_slice::<Value>(&bytes).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

fn installed_version(profile_dir: &Path, name: &str) -> Option<String> {
    if validate_npm_package_spec(name).is_err() {
        return None;
    }
    let package_path = profile_dir
        .join("node_modules")
        .join(name)
        .join("package.json");
    let object = read_json_object(&package_path)?;
    object
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(str::to_string)
}

fn linked_path(profile_dir: &Path, spec: &str) -> Option<PathBuf> {
    let raw = spec.strip_prefix("link:")?.trim();
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let path = Path::new(raw);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        profile_dir.join(path)
    };
    Some(normalize_lexical(&joined))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn bundles_of(object: &serde_json::Map<String, Value>) -> Vec<String> {
    object
        .get("dsh")
        .and_then(Value::as_object)
        .and_then(|dsh| dsh.get("profile"))
        .and_then(Value::as_object)
        .and_then(|profile| profile.get("bundles"))
        .and_then(Value::as_array)
        .map(|bundles| {
            bundles
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn scan_profile(profile_dir: &Path) -> DshProfileReport {
    let name = profile_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("profile")
        .to_string();
    let manifest = read_json_object(&profile_dir.join("package.json")).unwrap_or_default();
    let dependencies = manifest
        .get("dependencies")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let bundles = bundles_of(&manifest);
    let bundle_set: BTreeSet<&str> = bundles.iter().map(String::as_str).collect();

    let mut ordered = Vec::new();
    let mut seen = BTreeSet::new();
    for plugin_name in bundles
        .iter()
        .map(String::as_str)
        .chain(dependencies.keys().map(String::as_str))
    {
        if !plugin_name.is_empty() && seen.insert(plugin_name.to_string()) {
            ordered.push(plugin_name.to_string());
        }
    }

    let patch_path = profile_dir.join(CORDIS_PATCH_FILE);
    let patch_file = patch_path.to_string_lossy().into_owned();
    let patch = patch_stats(&patch_path);

    let mut plugins = Vec::with_capacity(ordered.len());
    for plugin_name in ordered {
        let spec = dependencies
            .get(&plugin_name)
            .and_then(Value::as_str)
            .map(str::to_string);
        let enabled = bundle_set.contains(plugin_name.as_str());
        let linked = spec
            .as_deref()
            .and_then(|value| linked_path(profile_dir, value));
        let target_missing = linked.as_ref().is_some_and(|path| !path.is_dir());
        let version = installed_version(profile_dir, &plugin_name);
        let (kind, mut state) =
            classify_plugin(&plugin_name, spec.as_deref(), enabled, version.as_deref());
        if target_missing {
            state = PluginState::Broken;
        }
        plugins.push(DshPluginInfo {
            enabled,
            kind: kind.as_str().to_string(),
            name: plugin_name,
            patch_file: patch_file.clone(),
            source_path: linked.map(|path| path.to_string_lossy().into_owned()),
            spec,
            state: state.as_str().to_string(),
            version,
        });
    }

    let enabled_count = plugins
        .iter()
        .filter(|plugin| plugin.state == PluginState::Enabled.as_str())
        .count();
    let broken_count = plugins
        .iter()
        .filter(|plugin| plugin.state == PluginState::Broken.as_str())
        .count();
    let installed_only_count = plugins
        .iter()
        .filter(|plugin| plugin.state == PluginState::Installed.as_str())
        .count();

    DshProfileReport {
        broken_count,
        enabled_count,
        installed_only_count,
        name,
        patch,
        path: profile_dir.to_string_lossy().into_owned(),
        plugin_count: plugins.len(),
        plugins,
    }
}

pub fn scan_profiles(profiles_dir: &Path) -> DshPluginsReport {
    let dsh_home = profiles_dir
        .file_name()
        .filter(|name| *name == "profiles")
        .and_then(|_| profiles_dir.parent())
        .unwrap_or(profiles_dir)
        .to_string_lossy()
        .into_owned();
    let profiles_dir_text = profiles_dir.to_string_lossy().into_owned();
    let mut report = DshPluginsReport {
        dsh_home,
        profiles: Vec::new(),
        profiles_dir: profiles_dir_text,
        reason: String::new(),
        secrets_redacted: true,
        summary: DshSummary {
            broken: 0,
            enabled: 0,
            installed_only: 0,
            plugins: 0,
            profiles: 0,
        },
    };

    let metadata = match fs::symlink_metadata(profiles_dir) {
        Ok(metadata) => metadata,
        Err(_) => {
            report.reason = "未找到 DSH profile 目录".to_string();
            return report;
        }
    };
    if is_link_like(&metadata) || !metadata.is_dir() {
        report.reason = "未找到 DSH profile 目录".to_string();
        return report;
    }

    let mut names = match fs::read_dir(profiles_dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || NON_PROFILE_DIRS.contains(&name.as_str()) {
                    return None;
                }
                let metadata = fs::symlink_metadata(entry.path()).ok()?;
                (metadata.is_dir() && !is_link_like(&metadata)).then_some(name)
            })
            .collect::<Vec<_>>(),
        Err(_) => Vec::new(),
    };
    names.sort();

    report.profiles = names
        .iter()
        .map(|name| scan_profile(&profiles_dir.join(name)))
        .collect();
    report.summary = DshSummary {
        profiles: report.profiles.len(),
        plugins: report.profiles.iter().map(|p| p.plugin_count).sum(),
        enabled: report.profiles.iter().map(|p| p.enabled_count).sum(),
        broken: report.profiles.iter().map(|p| p.broken_count).sum(),
        installed_only: report.profiles.iter().map(|p| p.installed_only_count).sum(),
    };
    if report.profiles.is_empty() {
        report.reason = "未找到 profile 目录".to_string();
    }
    report
}

pub fn scan_with_filter(
    paths: &DshPaths,
    profile: Option<&str>,
) -> Result<DshPluginsReport, AppError> {
    let Some(profile) = profile else {
        return Ok(scan_profiles(paths.profiles_dir()));
    };
    let profile_dir = paths.profile_dir(profile)?;
    let metadata = fs::symlink_metadata(&profile_dir).map_err(|_| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "requested DSH profile does not exist",
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "requested DSH profile is not a regular directory",
        ));
    }
    let scanned = scan_profile(&profile_dir);
    let report = DshPluginsReport {
        dsh_home: paths.dsh_home().to_string_lossy().into_owned(),
        profiles_dir: paths.profiles_dir().to_string_lossy().into_owned(),
        profiles: vec![scanned],
        reason: String::new(),
        secrets_redacted: true,
        summary: DshSummary {
            broken: 0,
            enabled: 0,
            installed_only: 0,
            plugins: 0,
            profiles: 0,
        },
    };
    let summary = DshSummary {
        profiles: 1,
        plugins: report.profiles[0].plugin_count,
        enabled: report.profiles[0].enabled_count,
        broken: report.profiles[0].broken_count,
        installed_only: report.profiles[0].installed_only_count,
    };
    Ok(DshPluginsReport { summary, ..report })
}

pub fn format_dsh_plugins_report(report: &DshPluginsReport) -> String {
    let summary = &report.summary;
    let mut lines = vec![
        format!(
            "DSH plugins: profiles={} plugins={} enabled={} installed={} broken={}",
            summary.profiles,
            summary.plugins,
            summary.enabled,
            summary.installed_only,
            summary.broken
        ),
        "cordis.patch.yml config values: [REDACTED]".to_string(),
    ];
    if !report.reason.is_empty() {
        lines.push(format!("reason: {}", report.reason));
    }
    for profile in &report.profiles {
        lines.push(format!(
            "profile {}: plugins={} enabled={} installed={} broken={} patch_entries={} patch_layers={}",
            profile.name,
            profile.plugin_count,
            profile.enabled_count,
            profile.installed_only_count,
            profile.broken_count,
            profile.patch.entries,
            profile.patch.layers
        ));
        for plugin in &profile.plugins {
            lines.push(format!(
                "  - {} [{}] state={} version={}",
                plugin.name,
                plugin.kind,
                plugin.state,
                plugin.version.as_deref().unwrap_or("-")
            ));
        }
    }
    redact_sensitive_text(&lines.join("\n"))
}

const SENSITIVE_KEY_PARTS: &[&str] = &[
    "apikey",
    "api_key",
    "api-key",
    "token",
    "secret",
    "password",
    "passwd",
    "authorization",
    "baseurl",
    "base_url",
    "credential",
];

fn looks_sensitive_key(key: &str) -> bool {
    let normalized = key
        .trim()
        .trim_matches(|ch| matches!(ch, '"' | '\'' | ' ' | '\t' | '-' | '_'))
        .replace(['_', '-', ' '], "")
        .to_ascii_lowercase();
    SENSITIVE_KEY_PARTS
        .iter()
        .map(|part| part.replace(['_', '-'], ""))
        .any(|part| normalized.contains(&part))
}

fn looks_secret_key(key: &str) -> bool {
    let normalized = key
        .trim()
        .trim_matches(|ch| matches!(ch, '"' | '\'' | ' ' | '\t' | '-' | '_'))
        .replace(['_', '-', ' '], "")
        .to_ascii_lowercase();
    looks_sensitive_key(key) && !normalized.contains("baseurl")
}

fn meaningful_secret_value(value: &str) -> bool {
    let mut value = value.trim();
    if (value.starts_with('"') && value.ends_with('"') && value.len() >= 2)
        || (value.starts_with('\'') && value.ends_with('\'') && value.len() >= 2)
    {
        value = value[1..value.len() - 1].trim();
    }
    if value.is_empty() {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "null"
            | "~"
            | "true"
            | "false"
            | "[]"
            | "{}"
            | "redacted"
            | "[redacted]"
            | "<redacted>"
            | "***"
            | "******"
            | "|"
            | ">"
            | "|-"
            | ">-"
            | "|+"
            | ">+"
    ) {
        return false;
    }
    if lower.starts_with("{{secret_") && lower.ends_with("}}") {
        return false;
    }
    if lower.contains("redacted")
        && (lower.contains('[') || lower.contains('<') || lower == "redacted")
    {
        return false;
    }
    true
}

fn block_scalar_has_content(value: &str, following: &[&str]) -> bool {
    if !matches!(value.trim(), "|" | ">" | "|-" | ">-" | "|+" | ">+") {
        return false;
    }
    following
        .iter()
        .take_while(|line| {
            line.trim().is_empty() || line.starts_with(' ') || line.starts_with('\t')
        })
        .any(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
}

fn line_has_sensitive_assignment(line: &str, following: &[&str]) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return false;
    }
    for delimiter in [':', '='] {
        let mut search = 0;
        while let Some(relative) = trimmed[search..].find(delimiter) {
            let index = search + relative;
            if delimiter == ':' && trimmed[..index].contains("://") {
                search = index + 1;
                continue;
            }
            let before = &trimmed[..index];
            let key_start = before
                .char_indices()
                .rev()
                .take_while(|(_, ch)| {
                    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '"' | '\'' | ' ' | '\t')
                })
                .last()
                .map(|(offset, _)| offset)
                .unwrap_or(0);
            let key = before[key_start..].trim();
            let after = &trimmed[index + 1..];
            let value_end = after.find([',', '}', ']']).unwrap_or(after.len());
            let value = after[..value_end].trim();
            if looks_secret_key(key)
                && (meaningful_secret_value(value) || block_scalar_has_content(value, following))
            {
                return true;
            }
            search = index + 1;
        }
    }
    false
}

fn line_has_embedded_secret(line: &str) -> bool {
    if let Some(scheme) = line.find("://") {
        let authority_start = scheme + 3;
        let authority_end = line[authority_start..]
            .find(['/', '?', '#'])
            .map(|offset| authority_start + offset)
            .unwrap_or(line.len());
        if line[authority_start..authority_end].contains('@') {
            return true;
        }
    }
    for marker in ["sk-", "tok_"] {
        let mut search_from = 0;
        while let Some(relative) = line[search_from..].find(marker) {
            let start = search_from + relative + marker.len();
            let token_len = line[start..]
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
                .map(char::len_utf8)
                .sum::<usize>();
            if token_len >= 6 {
                return true;
            }
            search_from = start;
        }
    }
    let lower = line.to_ascii_lowercase();
    for query_key in [
        "token=",
        "api_key=",
        "apikey=",
        "secret=",
        "password=",
        "access_token=",
    ] {
        let mut search_from = 0;
        while let Some(relative) = lower[search_from..].find(query_key) {
            let start = search_from + relative + query_key.len();
            let end = lower[start..]
                .find(|ch: char| {
                    ch == '&' || ch.is_whitespace() || ch == '#' || ch == '"' || ch == '\''
                })
                .map(|offset| start + offset)
                .unwrap_or(lower.len());
            if meaningful_secret_value(&line[start..end]) {
                return true;
            }
            search_from = start;
        }
    }
    false
}

pub fn contains_sensitive_content(input: &str) -> bool {
    let lines: Vec<&str> = input.lines().collect();
    lines.iter().enumerate().any(|(index, line)| {
        line_has_sensitive_assignment(line, &lines[index + 1..]) || line_has_embedded_secret(line)
    })
}

fn redact_line(line: &str) -> String {
    let (content, newline) = match line.strip_suffix('\n') {
        Some(content) => (content, "\n"),
        None => (line, ""),
    };
    let indent_len = content.len() - content.trim_start().len();
    let indent = &content[..indent_len];
    let trimmed = &content[indent_len..];

    if let Some(delimiter_index) = trimmed
        .find(':')
        .or_else(|| trimmed.find('='))
        .filter(|index| !trimmed[..*index].contains("://"))
    {
        let key = &trimmed[..delimiter_index];
        if looks_sensitive_key(key) {
            return format!("{indent}{}: [REDACTED]{newline}", key.trim());
        }
    }

    let mut cleaned = content.to_string();
    if let Some(scheme_index) = cleaned.find("://") {
        let authority_start = scheme_index + 3;
        let authority_end = cleaned[authority_start..]
            .find('/')
            .map(|offset| authority_start + offset)
            .unwrap_or(cleaned.len());
        if let Some(at_offset) = cleaned[authority_start..authority_end].find('@') {
            let at = authority_start + at_offset;
            cleaned.replace_range(authority_start..at, "[REDACTED]");
        }
    }

    for marker in ["sk-", "tok_"] {
        let mut search_from = 0_usize;
        while let Some(relative) = cleaned[search_from..].find(marker) {
            let start = search_from + relative;
            let tail = &cleaned[start + marker.len()..];
            let token_len = tail
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
                .map(char::len_utf8)
                .sum::<usize>();
            if token_len >= 6 {
                let end = start + marker.len() + token_len;
                cleaned.replace_range(start..end, "[REDACTED]");
                search_from = start + "[REDACTED]".len();
            } else {
                search_from = start + marker.len();
            }
        }
    }

    for query_key in [
        "token=",
        "api_key=",
        "apikey=",
        "secret=",
        "password=",
        "access_token=",
    ] {
        let mut search_from = 0_usize;
        loop {
            let lower = cleaned.to_ascii_lowercase();
            let Some(relative) = lower[search_from..].find(query_key) else {
                break;
            };
            let value_start = search_from + relative + query_key.len();
            let value_len = cleaned[value_start..]
                .find(|ch: char| ch == '&' || ch.is_whitespace() || ch == '#')
                .unwrap_or(cleaned.len() - value_start);
            if value_len > 0 {
                cleaned.replace_range(value_start..value_start + value_len, "[REDACTED]");
            }
            search_from = value_start + "[REDACTED]".len();
        }
    }

    format!("{cleaned}{newline}")
}

pub fn redact_sensitive_text(input: &str) -> String {
    input.lines().map(redact_line).collect::<String>()
}

pub fn redact_with_known_secrets(input: &str, secrets: &[&str]) -> String {
    let mut output = input.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            output = output.replace(secret, "[REDACTED]");
        }
    }
    redact_sensitive_text(&output)
}
