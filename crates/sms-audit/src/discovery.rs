use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sms_config::bootstrap::{
    load_discovered, save_discovered, BootstrapWriteResult, InstallDetection,
};
use sms_config::registry::{
    apply_tool_path_overrides, builtin_registry, expand_registry_path, normalized_name,
    RegistryPlatform, ToolRegistryEntry,
};
use sms_contracts::snapshot::ClientCandidate;
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;

pub const AI_IDE: &str = "AI IDE";
pub const IDE_PLUGIN: &str = "IDE Plugin";
pub const AI_AGENT: &str = "AI Agent";

pub const ONLY_BLOCKS: [&str; 7] = [
    "agents",
    "dsh",
    "endpoints",
    "mainstream",
    "mcp",
    "settings",
    "skills",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSource {
    Declared,
    AutoDiscovered,
    Manual,
}

impl ToolSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::AutoDiscovered => "auto_discovered",
            Self::Manual => "manual",
        }
    }

    const fn rank(self) -> u8 {
        match self {
            Self::Declared => 0,
            Self::Manual => 1,
            Self::AutoDiscovered => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveTool {
    pub name: String,
    #[serde(rename = "type")]
    pub client_type: String,
    pub source: ToolSource,
    pub sources: Vec<ToolSource>,
    pub aliases: Vec<String>,
    pub skills_paths: Vec<String>,
    pub config_path: Option<String>,
    pub format: Option<String>,
    pub mcp_attach: Vec<String>,
    pub has_explicit_attach: bool,
    pub mcp_support: Option<bool>,
    pub fix_supported: bool,
    pub non_agent: bool,
    pub raw: serde_json::Value,
}

impl EffectiveTool {
    pub fn supports_mcp(&self) -> bool {
        self.mcp_support.unwrap_or_else(|| self.auto_configurable())
    }

    pub fn auto_configurable(&self) -> bool {
        self.config_path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty())
    }

    pub fn to_registry_value(&self) -> serde_json::Value {
        if self.raw.is_object() {
            return self.raw.clone();
        }
        let mut object = serde_json::Map::new();
        object.insert(
            "name".to_string(),
            serde_json::Value::String(self.name.clone()),
        );
        object.insert(
            "type".to_string(),
            serde_json::Value::String(self.client_type.clone()),
        );
        if !self.skills_paths.is_empty() {
            object.insert(
                "skills_paths".to_string(),
                serde_json::Value::Array(
                    self.skills_paths
                        .iter()
                        .cloned()
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
        }
        if let Some(path) = &self.config_path {
            object.insert(
                "config_path".to_string(),
                serde_json::Value::String(path.clone()),
            );
        }
        serde_json::Value::Object(object)
    }
}

pub fn current_registry_platform() -> RegistryPlatform {
    RegistryPlatform::current()
}

pub fn select_registry(platform: RegistryPlatform) -> Result<Vec<ToolRegistryEntry>, AppError> {
    builtin_registry(platform)
}

pub fn select_registry_with_config(
    platform: RegistryPlatform,
    config: &serde_json::Value,
) -> Result<Vec<ToolRegistryEntry>, AppError> {
    let mut entries = builtin_registry(platform)?;
    if config.get("tool_paths").is_some() {
        apply_tool_path_overrides(&mut entries, config)?;
    }
    Ok(entries)
}

pub fn registry_effective_tools(
    platform: RegistryPlatform,
) -> Result<Vec<EffectiveTool>, AppError> {
    let entries = builtin_registry(platform)?;
    let mut values = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut value = serde_json::to_value(entry)
            .map_err(|error| AppError::new(ErrorCode::ExecutionError, error.to_string()))?;
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "auto_discovered".to_string(),
                serde_json::Value::Bool(false),
            );
        }
        values.push(value);
    }
    Ok(build_effective_tools(
        values
            .into_iter()
            .map(|value| (ToolSource::Declared, value))
            .collect(),
        &BTreeSet::new(),
    ))
}

pub fn resolve_discovered_file(paths: &AppPaths) -> PathBuf {
    paths.discovered_tools_path()
}

pub fn load_discovered_tools(paths: &AppPaths) -> Result<Vec<serde_json::Value>, AppError> {
    load_discovered(paths)
}

pub fn save_discovered_tools(
    paths: &AppPaths,
    discovered: &[serde_json::Value],
    dry_run: bool,
) -> Result<BootstrapWriteResult, AppError> {
    save_discovered(paths, discovered, dry_run, true)
}

pub fn load_effective_tools(
    paths: &AppPaths,
    config: &serde_json::Value,
) -> Result<Vec<EffectiveTool>, AppError> {
    let discovered = load_discovered(paths)?;
    Ok(effective_tools(config, &discovered))
}

pub fn infer_tool_type(tool_name: &str) -> &'static str {
    let lowered = tool_name.to_ascii_lowercase();
    let ide_keywords = [
        "cursor",
        "trae",
        "windsurf",
        "vscode",
        "vs code",
        "visual studio",
        "zed",
        "idea",
        "pycharm",
        "webstorm",
        "clawdbot",
    ];
    let plugin_keywords = [
        "cline",
        "roo",
        "copilot",
        "tabnine",
        "cody",
        "continue",
        "augment",
        "codeium",
        "lingma",
        "qoder",
        "comate",
        "codearts",
        "amazonq",
        "q-developer",
    ];
    let agent_keywords = [
        "claude",
        "codex",
        "aider",
        "opencode",
        "codebuddy",
        "reasonix",
        "gemini",
        "goose",
        "hermes",
        "dsh",
        "harness",
        "devin",
        "openclaw",
        "kimi",
        "moonshot",
        "qwen",
        "doubao",
        "deepseek",
        "workbuddy",
        "cherry",
        "ghcp-appmod",
    ];

    if ide_keywords.iter().any(|keyword| lowered.contains(keyword)) {
        return AI_IDE;
    }
    if plugin_keywords
        .iter()
        .any(|keyword| lowered.contains(keyword))
    {
        return IDE_PLUGIN;
    }
    if agent_keywords
        .iter()
        .any(|keyword| lowered.contains(keyword))
    {
        return AI_AGENT;
    }
    if lowered.contains("ide") || lowered.contains("editor") {
        return AI_IDE;
    }
    if lowered.contains("plugin") || lowered.contains("extension") {
        return IDE_PLUGIN;
    }
    AI_AGENT
}

pub fn effective_tools(
    config: &serde_json::Value,
    discovered: &[serde_json::Value],
) -> Vec<EffectiveTool> {
    let mut inputs = Vec::new();
    for field in ["mcp_tools", "tools"] {
        if let Some(items) = config.get(field).and_then(serde_json::Value::as_array) {
            for item in items {
                inputs.push((ToolSource::Declared, item.clone()));
            }
        }
    }
    for item in discovered {
        let source = if item
            .get("auto_discovered")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            ToolSource::AutoDiscovered
        } else {
            ToolSource::Manual
        };
        inputs.push((source, item.clone()));
    }
    build_effective_tools(inputs, &disabled_names(config))
}

pub fn merge_config_and_clients(
    config: &serde_json::Value,
    clients: &[ClientCandidate],
) -> Vec<EffectiveTool> {
    let mut inputs = Vec::new();
    for field in ["mcp_tools", "tools"] {
        if let Some(items) = config.get(field).and_then(serde_json::Value::as_array) {
            for item in items {
                inputs.push((ToolSource::Declared, item.clone()));
            }
        }
    }
    for client in clients {
        let mut object = serde_json::Map::new();
        object.insert(
            "name".to_string(),
            serde_json::Value::String(client.name.clone()),
        );
        if !client.r#type.trim().is_empty() {
            object.insert(
                "type".to_string(),
                serde_json::Value::String(client.r#type.clone()),
            );
        }
        if !client.skills_paths.is_empty() {
            object.insert(
                "skills_paths".to_string(),
                serde_json::Value::Array(
                    client
                        .skills_paths
                        .iter()
                        .cloned()
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
        }
        if let Some(path) = &client.config_path {
            object.insert(
                "config_path".to_string(),
                serde_json::Value::String(path.clone()),
            );
        }
        inputs.push((ToolSource::Manual, serde_json::Value::Object(object)));
    }
    build_effective_tools(inputs, &disabled_names(config))
}

pub fn client_candidates(tools: &[EffectiveTool]) -> Vec<ClientCandidate> {
    tools
        .iter()
        .map(|tool| ClientCandidate {
            config_path: tool.config_path.clone(),
            name: tool.name.clone(),
            skills_paths: tool.skills_paths.clone(),
            r#type: tool.client_type.clone(),
        })
        .collect()
}

pub fn filter_ghost_entries(
    tools: Vec<EffectiveTool>,
    detections: &BTreeMap<String, InstallDetection>,
) -> Vec<EffectiveTool> {
    tools
        .into_iter()
        .filter(|tool| {
            detections
                .get(&normalized_name(&tool.name))
                .is_none_or(|detection| detection.install_state != "none")
        })
        .collect()
}

pub fn scan_for_new_tools(
    config: &serde_json::Value,
    discovered: &[serde_json::Value],
    home_root: &Path,
) -> Vec<serde_json::Value> {
    let auto_discover = match config.get("auto_discover") {
        Some(serde_json::Value::Object(object)) => object,
        _ => return Vec::new(),
    };
    if !auto_discover
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return Vec::new();
    }

    let mut known = BTreeSet::new();
    for field in ["mcp_tools", "tools"] {
        for entry in config
            .get(field)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            for raw in string_list(entry.get("skills_paths")) {
                known.insert(path_key(&expand_path(&raw, home_root)));
            }
        }
    }
    for entry in discovered {
        for raw in string_list(entry.get("skills_paths")) {
            known.insert(path_key(&expand_path(&raw, home_root)));
        }
    }
    let unified_dir = config
        .get("unified_skills_dir")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("~/.skills");
    known.insert(path_key(&expand_path(unified_dir, home_root)));

    let mut excluded = BTreeSet::new();
    for raw in string_list(auto_discover.get("exclude_paths")) {
        for path in expand_pattern(&raw, home_root) {
            excluded.insert(path_key(&path));
        }
    }

    let mut matches = Vec::new();
    for raw in string_list(auto_discover.get("scan_paths")) {
        for path in expand_pattern(&raw, home_root) {
            if path.is_dir() {
                matches.push((path_key(&path), path));
            }
        }
    }
    matches.sort_by(|left, right| left.0.cmp(&right.0));
    matches.dedup_by(|left, right| left.0 == right.0);

    let mut new_tools = Vec::new();
    for (key, matched) in matches {
        if known.contains(&key) || excluded.contains(&key) {
            continue;
        }
        let Some(name) = discovered_tool_name(&matched) else {
            continue;
        };
        new_tools.push(serde_json::json!({
            "name": name,
            "type": infer_tool_type(&name),
            "skills_paths": [matched.to_string_lossy().into_owned()],
            "backup_suffix": ".bak",
            "auto_discovered": true
        }));
    }
    new_tools
}

pub fn parse_only(only: &[String]) -> Result<Option<BTreeSet<String>>, AppError> {
    let mut names = BTreeSet::new();
    for raw in only {
        for part in raw.split(',') {
            let name = part.trim().to_ascii_lowercase();
            if name.is_empty() {
                continue;
            }
            if !ONLY_BLOCKS.contains(&name.as_str()) {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "未知的 --only 块名: {name}（可用: {}）",
                        ONLY_BLOCKS.join(", ")
                    ),
                ));
            }
            names.insert(name);
        }
    }
    Ok((!names.is_empty()).then_some(names))
}

fn build_effective_tools(
    inputs: Vec<(ToolSource, serde_json::Value)>,
    disabled: &BTreeSet<String>,
) -> Vec<EffectiveTool> {
    struct Accumulator {
        raw: serde_json::Value,
        sources: Vec<ToolSource>,
    }

    let mut order = Vec::new();
    let mut merged: BTreeMap<String, Accumulator> = BTreeMap::new();
    for (source, entry) in inputs {
        if !entry.is_object() {
            continue;
        }
        let Some(name) = entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .filter(|name| !name.trim().is_empty())
        else {
            continue;
        };
        let key = normalized_name(name);
        if key.is_empty() {
            continue;
        }
        if !merged.contains_key(&key) {
            order.push(key.clone());
        }
        let accumulator = merged.entry(key).or_insert_with(|| Accumulator {
            raw: serde_json::Value::Object(serde_json::Map::new()),
            sources: Vec::new(),
        });
        merge_json_value(&mut accumulator.raw, &entry);
        if !accumulator.sources.contains(&source) {
            accumulator.sources.push(source);
        }
    }

    let mut tools = Vec::new();
    for key in order {
        let Some(accumulator) = merged.remove(&key) else {
            continue;
        };
        if disabled.contains(&key) {
            continue;
        }
        let mut sources = accumulator.sources;
        sources.sort_by_key(|source| source.rank());
        let source = sources.first().copied().unwrap_or(ToolSource::Manual);
        let raw = accumulator.raw;
        let Some(name) = raw
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let client_type = raw
            .get("type")
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| infer_tool_type(&name).to_string());
        let skills_paths = string_list(raw.get("skills_paths"));
        let config_path = raw
            .get("config_path")
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        let format = raw
            .get("format")
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        let mcp_attach = string_list(raw.get("mcp_attach"));
        let mcp_support = raw.get("mcp_support").and_then(serde_json::Value::as_bool);
        let fix_supported = raw
            .get("fix_supported")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        let non_agent = raw
            .get("non_agent")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let aliases = string_list(raw.get("aliases"));
        let has_explicit_attach = !mcp_attach.is_empty();
        tools.push(EffectiveTool {
            name,
            client_type,
            source,
            sources,
            aliases,
            skills_paths,
            config_path,
            format,
            mcp_attach,
            has_explicit_attach,
            mcp_support,
            fix_supported,
            non_agent,
            raw,
        });
    }
    tools
}

fn merge_json_value(target: &mut serde_json::Value, incoming: &serde_json::Value) {
    if is_empty_value(incoming) {
        return;
    }
    match (target, incoming) {
        (serde_json::Value::Object(current), serde_json::Value::Object(next)) => {
            for (key, value) in next {
                if is_empty_value(value) {
                    continue;
                }
                match current.get_mut(key) {
                    Some(existing) => merge_json_value(existing, value),
                    None => {
                        current.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (serde_json::Value::Array(current), serde_json::Value::Array(next)) => {
            for item in next {
                if !current.contains(item) {
                    current.push(item.clone());
                }
            }
        }
        (current, next) if is_empty_value(current) && !is_empty_value(next) => {
            *current = next.clone();
        }
        _ => {}
    }
}

fn is_empty_value(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::String(text) => text.is_empty(),
        serde_json::Value::Array(items) => items.is_empty(),
        serde_json::Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

fn disabled_names(config: &serde_json::Value) -> BTreeSet<String> {
    string_list(config.get("disabled_tools"))
        .into_iter()
        .map(|name| normalized_name(&name))
        .filter(|name| !name.is_empty())
        .collect()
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

fn expand_path(raw: &str, home_root: &Path) -> PathBuf {
    let expanded = expand_registry_path(raw, home_root);
    if expanded.is_absolute() {
        expanded
    } else {
        home_root.join(expanded)
    }
}

fn expand_pattern(raw: &str, home_root: &Path) -> Vec<PathBuf> {
    let expanded = expand_path(raw, home_root);
    if !contains_glob(&expanded.to_string_lossy()) {
        return vec![expanded];
    }
    let mut current = vec![PathBuf::new()];
    for component in expanded.components() {
        let next = match component {
            Component::Prefix(prefix) => vec![PathBuf::from(prefix.as_os_str())],
            Component::RootDir => current
                .into_iter()
                .map(|base| {
                    let mut path = base;
                    path.push(Path::new(std::path::MAIN_SEPARATOR_STR));
                    path
                })
                .collect(),
            Component::CurDir => current,
            Component::ParentDir => current
                .into_iter()
                .map(|mut base| {
                    base.pop();
                    base
                })
                .collect(),
            Component::Normal(part) => {
                let part = part.to_string_lossy();
                if contains_glob(&part) {
                    let mut matched = Vec::new();
                    for base in &current {
                        let directory = if base.as_os_str().is_empty() {
                            Path::new(".")
                        } else {
                            base.as_path()
                        };
                        let Ok(entries) = fs::read_dir(directory) else {
                            continue;
                        };
                        let mut names: Vec<_> = entries
                            .flatten()
                            .filter_map(|entry| {
                                let name = entry.file_name().to_string_lossy().into_owned();
                                wildcard_match(&part, &name).then_some(name)
                            })
                            .collect();
                        names.sort();
                        for name in names {
                            matched.push(base.join(name));
                        }
                    }
                    matched
                } else {
                    current
                        .into_iter()
                        .map(|mut base| {
                            base.push(part.as_ref());
                            base
                        })
                        .collect()
                }
            }
        };
        current = next;
        if current.is_empty() {
            break;
        }
    }
    current
}

fn contains_glob(text: &str) -> bool {
    text.contains('*') || text.contains('?') || text.contains('[')
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    let pattern = if cfg!(windows) {
        pattern.to_ascii_lowercase()
    } else {
        pattern.to_string()
    };
    let value = if cfg!(windows) {
        value.to_ascii_lowercase()
    } else {
        value.to_string()
    };
    let tokens = parse_glob_tokens(&pattern);
    let value: Vec<char> = value.chars().collect();
    let mut table = vec![vec![false; value.len() + 1]; tokens.len() + 1];
    table[0][0] = true;
    for token_index in 1..=tokens.len() {
        if matches!(tokens[token_index - 1], GlobToken::Star) {
            table[token_index][0] = table[token_index - 1][0];
        }
    }
    for token_index in 1..=tokens.len() {
        for value_index in 1..=value.len() {
            table[token_index][value_index] = match &tokens[token_index - 1] {
                GlobToken::Star => {
                    table[token_index - 1][value_index] || table[token_index][value_index - 1]
                }
                token => {
                    table[token_index - 1][value_index - 1]
                        && glob_token_matches(token, value[value_index - 1])
                }
            };
        }
    }
    table[tokens.len()][value.len()]
}

#[derive(Debug, Clone)]
enum GlobToken {
    Star,
    Any,
    Literal(char),
    Class {
        negate: bool,
        ranges: Vec<(char, char)>,
    },
}

fn parse_glob_tokens(pattern: &str) -> Vec<GlobToken> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '*' => {
                if !matches!(tokens.last(), Some(GlobToken::Star)) {
                    tokens.push(GlobToken::Star);
                }
                index += 1;
            }
            '?' => {
                tokens.push(GlobToken::Any);
                index += 1;
            }
            '[' => {
                let mut cursor = index + 1;
                let negate = cursor < chars.len() && matches!(chars[cursor], '!' | '^');
                if negate {
                    cursor += 1;
                }
                let class_start = cursor;
                if cursor < chars.len() && chars[cursor] == ']' {
                    cursor += 1;
                }
                while cursor < chars.len() && chars[cursor] != ']' {
                    cursor += 1;
                }
                if cursor < chars.len() && cursor > class_start {
                    let body = &chars[class_start..cursor];
                    let mut ranges = Vec::new();
                    let mut body_index = 0;
                    while body_index < body.len() {
                        if body_index + 2 < body.len() && body[body_index + 1] == '-' {
                            ranges.push((body[body_index], body[body_index + 2]));
                            body_index += 3;
                        } else {
                            let ch = body[body_index];
                            ranges.push((ch, ch));
                            body_index += 1;
                        }
                    }
                    tokens.push(GlobToken::Class { negate, ranges });
                    index = cursor + 1;
                } else {
                    tokens.push(GlobToken::Literal('['));
                    index += 1;
                }
            }
            ch => {
                tokens.push(GlobToken::Literal(ch));
                index += 1;
            }
        }
    }
    tokens
}

fn glob_token_matches(token: &GlobToken, value: char) -> bool {
    match token {
        GlobToken::Star | GlobToken::Any => true,
        GlobToken::Literal(expected) => *expected == value,
        GlobToken::Class { negate, ranges } => {
            let found = ranges.iter().any(|(start, end)| {
                let lower = (*start).min(*end);
                let upper = (*start).max(*end);
                lower <= value && value <= upper
            });
            if *negate {
                !found
            } else {
                found
            }
        }
    }
}

fn discovered_tool_name(path: &Path) -> Option<String> {
    let candidate = path.parent()?.file_name()?.to_string_lossy().into_owned();
    (!candidate.trim().is_empty()).then_some(candidate)
}

fn path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| normalize_lexical(path));
    resolved.to_string_lossy().into_owned()
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}
