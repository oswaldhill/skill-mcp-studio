use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, FileMode};

use crate::codec_jsonc::validate_jsonc;
use crate::codec_toml::validate_toml;
use crate::overlays;
use crate::registry::normalized_name;
use crate::yaml_doc::{
    emit_yaml_deterministic, parse_yaml_tolerant, validate_yaml, YamlSpanDocument,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct YamlWriteResult {
    pub path: PathBuf,
    pub backup: Option<String>,
    pub sha256: String,
    pub verified: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    paths: AppPaths,
}

impl ConfigStore {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn config_path(&self) -> PathBuf {
        self.paths.config_path()
    }

    pub fn read_trunk(&self) -> Result<serde_json::Value, AppError> {
        read_config(&self.config_path())
    }

    pub fn load(&self) -> Result<serde_json::Value, AppError> {
        load_config_for_paths(&self.paths)
    }

    pub fn load_config(&self) -> Result<serde_json::Value, AppError> {
        self.load()
    }

    pub fn set_setting(
        &self,
        key: &str,
        value: &serde_json::Value,
        dry_run: bool,
    ) -> Result<YamlWriteResult, AppError> {
        let path = self.config_path();
        let raw = if path.is_file() {
            fs::read_to_string(&path)
                .map_err(|error| config_error(format!("cannot read config: {error}")))?
        } else {
            initial_config_text(&self.paths)?
        };
        let updated = set_setting_in_text(&raw, key, value)?;
        if dry_run {
            return Ok(YamlWriteResult {
                path,
                backup: None,
                sha256: sms_foundation::sha256_bytes(updated.as_bytes()),
                verified: true,
                dry_run: true,
            });
        }
        atomic_write_yaml(
            &path,
            updated.as_bytes(),
            yaml_file_mode(&path, 0o644),
            true,
        )
    }

    pub fn set_unified_dir(
        &self,
        directory: &str,
        dry_run: bool,
    ) -> Result<overlays::OverlayWriteResult, AppError> {
        overlays::set_unified_dir(
            &self.config_path(),
            directory,
            self.paths.user_home(),
            &self.paths.local_overrides_path(),
            dry_run,
        )
    }

    pub fn set_active_profile(
        &self,
        key: &str,
        dry_run: bool,
    ) -> Result<overlays::OverlayWriteResult, AppError> {
        overlays::set_active_profile(
            &self.config_path(),
            key,
            self.paths.user_home(),
            &self.paths.local_overrides_path(),
            dry_run,
        )
    }
}

pub fn config_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ConfigError, message.into())
}

pub fn normalize_name(name: &str) -> String {
    normalized_name(name)
}

pub fn read_yaml_file_or_empty(path: &Path) -> Result<serde_json::Value, AppError> {
    match fs::read_to_string(path) {
        Ok(text) => parse_yaml_tolerant(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(serde_json::Value::Object(serde_json::Map::new()))
        }
        Err(error) => Err(config_error(format!(
            "cannot read {}: {error}",
            path.display()
        ))),
    }
}

pub fn load_yaml_value(path: &Path) -> Result<serde_json::Value, AppError> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let value = parse_yaml_tolerant(&text)?;
            Ok(if value.is_null() {
                serde_json::Value::Object(serde_json::Map::new())
            } else {
                value
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(serde_json::Value::Object(serde_json::Map::new()))
        }
        Err(error) => Err(config_error(format!(
            "cannot read YAML {}: {error}",
            path.display()
        ))),
    }
}

pub fn read_config(path: &Path) -> Result<serde_json::Value, AppError> {
    let value = load_yaml_value(path)?;
    if value.is_object() {
        Ok(value)
    } else {
        Err(config_error("config root must be a mapping"))
    }
}

pub fn load_config(config_path: &Path, home_root: &Path) -> Result<serde_json::Value, AppError> {
    load_config_with_profile_override(config_path, home_root, None)
}

/// Load configuration using the `AppPaths` overrides carried by a CLI or Tauri
/// invocation (`--config`, `--profile`). Programmatic callers that only have
/// raw paths continue to use [`load_config`].
pub fn load_config_for_paths(paths: &AppPaths) -> Result<serde_json::Value, AppError> {
    let config_path = paths.config_path();
    let home_root = paths.user_home();
    let profile_override = paths
        .profile_override()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if config_path.is_file() {
        return load_config_with_profile_override(&config_path, home_root, profile_override);
    }
    let mut config = missing_config_value(profile_override);
    apply_local_overrides_to_missing_config(
        &mut config,
        &config_path,
        home_root,
        &paths.local_overrides_path(),
    )?;
    if let Some(profile) = profile_override {
        if let Some(object) = config.as_object_mut() {
            object.insert(
                "active_profile".to_string(),
                serde_json::Value::String(profile.to_string()),
            );
        }
    }
    apply_primary_git_source_from_ledger(&mut config, &config_path, home_root);
    Ok(config)
}

pub fn load_config_with_profile_override(
    config_path: &Path,
    home_root: &Path,
    profile_override: Option<&str>,
) -> Result<serde_json::Value, AppError> {
    let profile_override = profile_override
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if !config_path.is_file() {
        return Ok(missing_config_value(profile_override));
    }
    let mut config = read_config(config_path)?;
    if let Some(profile) = profile_override {
        if let Some(object) = config.as_object_mut() {
            object.insert(
                "active_profile".to_string(),
                serde_json::Value::String(profile.to_string()),
            );
        }
    }
    overlays::apply_profile_sources(&mut config, config_path, home_root)?;
    if let Some(profile) = profile_override {
        if let Some(object) = config.as_object_mut() {
            object.insert(
                "active_profile".to_string(),
                serde_json::Value::String(profile.to_string()),
            );
        }
    }
    apply_primary_git_source_from_ledger(&mut config, config_path, home_root);
    Ok(config)
}

fn missing_config_value(profile_override: Option<&str>) -> serde_json::Value {
    let mut config = serde_json::json!({
        "unified_skills_dir": "~/.skills",
        "auto_discover": {"enabled": false, "scan_paths": []},
        "tools": []
    });
    if let Some(profile) = profile_override {
        config["active_profile"] = serde_json::Value::String(profile.to_string());
    }
    config
}

fn initial_config_text(paths: &AppPaths) -> Result<String, AppError> {
    let config_path = paths.config_path();
    let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    let overlay = paths.local_overrides_path();
    let overlay_relative = relative_path(base_dir, &overlay)
        .to_string_lossy()
        .replace('\\', "/");
    let baseline = serde_json::json!({
        "schema_version": 1,
        "unified_skills_dir": "~/.skills",
        "auto_discover": {"enabled": false, "scan_paths": []},
        "profile_sources": [overlay_relative],
        "tools": []
    });
    emit_yaml_deterministic(&baseline)
}

fn apply_local_overrides_to_missing_config(
    config: &mut serde_json::Value,
    config_path: &Path,
    home_root: &Path,
    local_overrides: &Path,
) -> Result<(), AppError> {
    if !local_overrides.is_file() {
        return Ok(());
    }
    let existing = overlays::resolve_profile_sources(config_path, config, home_root)?;
    if existing.iter().any(|path| path == local_overrides) {
        return Ok(());
    }
    let original_sources = config.get("profile_sources").cloned();
    let mut staged = config.clone();
    staged["profile_sources"] = serde_json::Value::Array(vec![serde_json::Value::String(
        local_overrides.to_string_lossy().into_owned(),
    )]);
    overlays::apply_profile_sources(&mut staged, config_path, home_root)?;
    match original_sources {
        Some(sources) => staged["profile_sources"] = sources,
        None => {
            if let Some(object) = staged.as_object_mut() {
                object.remove("profile_sources");
            }
        }
    }
    *config = staged;
    Ok(())
}

pub fn validate_config_text(format: &str, text: &str) -> Result<(), AppError> {
    match format {
        "cordis_yaml" => {
            parse_yaml_tolerant(text)?;
            Ok(())
        }
        "yaml" => validate_yaml(text),
        "json" | "reasonix" => serde_json::from_str::<serde_json::Value>(text)
            .map(|_| ())
            .map_err(|error| config_error(format!("JSON parse error: {error}"))),
        "jsonc" => validate_jsonc(text),
        "toml" | "reasonix_toml" => {
            validate_toml(text)?;
            Ok(())
        }
        other => Err(AppError::new(
            ErrorCode::UnsupportedFormat,
            format!("unsupported configuration format: {other}"),
        )),
    }
}

pub fn set_setting_in_text(
    raw: &str,
    key: &str,
    value: &serde_json::Value,
) -> Result<String, AppError> {
    if key.trim().is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "setting key must not be empty",
        ));
    }
    let document = YamlSpanDocument::new(raw)?;
    document.set_value(&["settings", key], value)
}

pub fn merge_profiles(
    trunk: &serde_json::Value,
    overlays_in_order: &[serde_json::Value],
) -> Result<serde_json::Value, AppError> {
    if !trunk.is_object() {
        return Err(config_error("config root must be a mapping"));
    }
    let mut merged = trunk.clone();
    for overlay in overlays_in_order {
        if overlay.is_null() {
            continue;
        }
        let source = overlay
            .as_object()
            .ok_or_else(|| config_error("profile source must be a mapping"))?;
        let target = merged
            .as_object_mut()
            .ok_or_else(|| config_error("config root must be a mapping"))?;
        if let Some(profiles) = source.get("profiles") {
            let profiles = profiles
                .as_object()
                .filter(|map| !map.is_empty())
                .ok_or_else(|| config_error("'profiles' must be a non-empty mapping"))?;
            let target_profiles = target
                .entry("profiles")
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if !target_profiles.is_object() {
                *target_profiles = serde_json::Value::Object(serde_json::Map::new());
            }
            let map = target_profiles.as_object_mut().expect("object ensured");
            for (name, value) in profiles {
                if value.is_null() {
                    map.remove(name);
                } else {
                    map.insert(name.clone(), value.clone());
                }
            }
        }
        if let Some(active) = source.get("active_profile") {
            target.insert("active_profile".to_string(), active.clone());
        }
        if let Some(path) = source
            .get("unified_skills_dir")
            .and_then(serde_json::Value::as_str)
            .filter(|path| !path.trim().is_empty())
        {
            target.insert(
                "unified_skills_dir".to_string(),
                serde_json::Value::String(path.to_string()),
            );
        }
        if let Some(auto) = source
            .get("auto_discover")
            .and_then(serde_json::Value::as_object)
        {
            let target_auto = target
                .entry("auto_discover")
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if !target_auto.is_object() {
                *target_auto = serde_json::Value::Object(serde_json::Map::new());
            }
            for (key, value) in auto {
                target_auto
                    .as_object_mut()
                    .expect("object ensured")
                    .insert(key.clone(), value.clone());
            }
        }
        if let Some(templates) = source
            .get("templates")
            .and_then(serde_json::Value::as_object)
        {
            let target_templates = target
                .entry("templates")
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if !target_templates.is_object() {
                *target_templates = serde_json::Value::Object(serde_json::Map::new());
            }
            for (key, value) in templates {
                target_templates
                    .as_object_mut()
                    .expect("object ensured")
                    .insert(key.clone(), value.clone());
            }
        }
        if let Some(disabled) = source
            .get("disabled_tools")
            .and_then(serde_json::Value::as_array)
        {
            let mut names: BTreeSet<String> = target
                .get("disabled_tools")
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
            for item in disabled {
                if let Some(name) = item.as_str() {
                    let normalized = normalized_name(name);
                    if !normalized.is_empty() {
                        names.insert(normalized);
                    }
                }
            }
            target.insert(
                "disabled_tools".to_string(),
                serde_json::Value::Array(
                    names.into_iter().map(serde_json::Value::String).collect(),
                ),
            );
        }
    }
    Ok(merged)
}

pub fn atomic_write_yaml(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    backup: bool,
) -> Result<YamlWriteResult, AppError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if !parent.is_dir() {
            fs::create_dir_all(parent).map_err(|error| {
                config_error(format!(
                    "cannot create directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
    }
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        path,
        bytes,
        FileMode::Exact(mode),
        AtomicWriteOptions { backup },
    )?;
    Ok(YamlWriteResult {
        path: path.to_path_buf(),
        backup: receipt.backup.map(|record| record.path),
        sha256: receipt.sha256,
        verified: receipt.verified,
        dry_run: false,
    })
}

pub fn yaml_file_mode(path: &Path, default: u32) -> u32 {
    match fs::symlink_metadata(path) {
        Ok(metadata) => sms_foundation::permissions::file_mode_bits(&metadata, default),
        Err(_) => default,
    }
}

pub fn register_profile_source(
    config_path: &Path,
    home_root: &Path,
    overlay_path: &Path,
    dry_run: bool,
) -> Result<Option<YamlWriteResult>, AppError> {
    if !config_path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(config_path)
        .map_err(|error| config_error(format!("cannot read config: {error}")))?;
    let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    let relative = relative_path(base_dir, overlay_path);
    let relative_text = relative.to_string_lossy().replace('\\', "/");
    if raw.contains(&relative_text)
        || raw.contains(&overlay_path.to_string_lossy().replace('\\', "/"))
    {
        return Ok(None);
    }
    let _ = home_root;
    let document = YamlSpanDocument::new(&raw)?;
    let updated = if document.has_key(&["profile_sources"]) {
        document.append_sequence_value(&["profile_sources"], &relative_text)?
    } else {
        document.set_value(
            &["profile_sources"],
            &serde_json::Value::Array(vec![serde_json::Value::String(relative_text)]),
        )?
    };
    if dry_run {
        return Ok(Some(YamlWriteResult {
            path: config_path.to_path_buf(),
            backup: None,
            sha256: sms_foundation::sha256_bytes(updated.as_bytes()),
            verified: true,
            dry_run: true,
        }));
    }
    atomic_write_yaml(
        config_path,
        updated.as_bytes(),
        yaml_file_mode(config_path, 0o644),
        true,
    )
    .map(Some)
}

fn relative_path(base: &Path, target: &Path) -> PathBuf {
    let base: Vec<Component<'_>> = base.components().collect();
    let target: Vec<Component<'_>> = target.components().collect();
    let mut common = 0;
    while common < base.len() && common < target.len() && base[common] == target[common] {
        common += 1;
    }
    let mut result = PathBuf::new();
    for _ in common..base.len() {
        result.push("..");
    }
    for component in &target[common..] {
        result.push(component.as_os_str());
    }
    result
}

pub fn load_git_sources(paths: &AppPaths) -> Result<Vec<serde_json::Value>, AppError> {
    let path = paths.git_sources_path();
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let value = read_yaml_file_or_empty(&path)?;
    if value.is_null() {
        return Ok(Vec::new());
    }
    let root = value
        .as_object()
        .ok_or_else(|| config_error("Git source configuration root must be a mapping"))?;
    let sources = root
        .get("sources")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
    let sources = sources
        .as_array()
        .ok_or_else(|| config_error("Git source 'sources' must be a list"))?;
    Ok(sources
        .iter()
        .filter(|item| item.is_object())
        .cloned()
        .collect())
}

pub fn save_git_sources(
    paths: &AppPaths,
    sources: &[serde_json::Value],
    dry_run: bool,
) -> Result<YamlWriteResult, AppError> {
    let path = paths.git_sources_path();
    let document = serde_json::json!({
        "schema_version": 1,
        "sources": sources,
    });
    let rendered = emit_yaml_deterministic(&document)?;
    if dry_run {
        return Ok(YamlWriteResult {
            path,
            backup: None,
            sha256: sms_foundation::sha256_bytes(rendered.as_bytes()),
            verified: true,
            dry_run: true,
        });
    }
    atomic_write_yaml(
        &path,
        rendered.as_bytes(),
        yaml_file_mode(&path, 0o600),
        true,
    )
}

pub fn apply_primary_git_source_from_ledger(
    config: &mut serde_json::Value,
    config_path: &Path,
    home_root: &Path,
) {
    let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    let candidates = [
        base_dir.join("git_sources.yaml"),
        base_dir.join("data").join("git_sources.yaml"),
    ];
    let ledger = candidates.iter().find(|path| path.is_file());
    let sources = ledger
        .and_then(|path| load_git_sources_at(path).ok())
        .unwrap_or_default();
    let primary_path = sources
        .iter()
        .find(|source| source.get("primary").and_then(serde_json::Value::as_bool) == Some(true))
        .and_then(|source| source.get("path").and_then(serde_json::Value::as_str))
        .map(|path| path.to_string());
    let directory = primary_path.unwrap_or_else(|| {
        let fallback = home_root.join(".skills-manager").join("skills");
        fallback.to_string_lossy().into_owned()
    });
    if let Some(object) = config.as_object_mut() {
        if primary_path_is_present(&sources)
            || object
                .get("unified_skills_dir")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|value| value.trim().is_empty())
        {
            object.insert(
                "unified_skills_dir".to_string(),
                serde_json::Value::String(directory),
            );
        }
    }
}

fn primary_path_is_present(sources: &[serde_json::Value]) -> bool {
    sources.iter().any(|source| {
        source.get("primary").and_then(serde_json::Value::as_bool) == Some(true)
            && source
                .get("path")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|path| !path.trim().is_empty())
    })
}

fn load_git_sources_at(path: &Path) -> Result<Vec<serde_json::Value>, AppError> {
    let value = read_yaml_file_or_empty(path)?;
    let root = value
        .as_object()
        .ok_or_else(|| config_error("Git source configuration root must be a mapping"))?;
    Ok(root
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketSource {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl MarketSource {
    pub fn normalize(mut self) -> Result<Self, AppError> {
        self.id = self.id.trim().to_string();
        if self.id.is_empty() {
            return Err(config_error("market source id is required"));
        }
        if !matches!(self.kind.as_str(), "skills-sh" | "github-repo") {
            return Err(config_error(format!(
                "unknown market source type: {}",
                self.kind
            )));
        }
        if self.kind == "github-repo" && self.url.as_deref().is_none_or(|url| url.trim().is_empty())
        {
            return Err(config_error("github-repo market source requires a url"));
        }
        if self.label.trim().is_empty() {
            self.label = self.id.clone();
        }
        Ok(self)
    }
}

pub fn default_market_sources() -> Vec<MarketSource> {
    vec![MarketSource {
        id: "skills-sh".to_string(),
        label: "skills.sh 社区技能库".to_string(),
        kind: "skills-sh".to_string(),
        url: None,
        enabled: true,
    }]
}

pub type MarketSourceLoad = (Vec<MarketSource>, bool, Vec<(String, String)>);

pub fn load_market_sources(paths: &AppPaths) -> Result<MarketSourceLoad, AppError> {
    let path = paths.market_sources_path();
    if !path.is_file() {
        return Ok((default_market_sources(), true, Vec::new()));
    }
    let value = match read_yaml_file_or_empty(&path) {
        Ok(value) => value,
        Err(_) => return Ok((default_market_sources(), true, Vec::new())),
    };
    let Some(items) = value.as_array() else {
        return Ok((default_market_sources(), true, Vec::new()));
    };
    let mut sources = Vec::new();
    let mut invalid = Vec::new();
    for item in items {
        let Some(object) = item.as_object() else {
            continue;
        };
        let id = object
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?")
            .to_string();
        let parsed = MarketSource {
            id: id.clone(),
            label: object
                .get("label")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            kind: object
                .get("type")
                .or_else(|| object.get("kind"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            url: object
                .get("url")
                .and_then(serde_json::Value::as_str)
                .filter(|url| !url.trim().is_empty())
                .map(str::to_string),
            enabled: object
                .get("enabled")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
        };
        match parsed.normalize() {
            Ok(source) => sources.push(source),
            Err(error) => invalid.push((id, error.message)),
        }
    }
    Ok((sources, false, invalid))
}

pub fn save_market_sources(
    paths: &AppPaths,
    sources: &[MarketSource],
    dry_run: bool,
) -> Result<YamlWriteResult, AppError> {
    let path = paths.market_sources_path();
    let value = serde_json::to_value(sources)
        .map_err(|error| config_error(format!("cannot serialize market sources: {error}")))?;
    let rendered = emit_yaml_deterministic(&value)?;
    if dry_run {
        return Ok(YamlWriteResult {
            path,
            backup: None,
            sha256: sms_foundation::sha256_bytes(rendered.as_bytes()),
            verified: true,
            dry_run: true,
        });
    }
    atomic_write_yaml(
        &path,
        rendered.as_bytes(),
        yaml_file_mode(&path, 0o644),
        true,
    )
}

pub fn set_market_source(
    paths: &AppPaths,
    source: MarketSource,
    dry_run: bool,
) -> Result<(String, YamlWriteResult), AppError> {
    let normalized = source.normalize()?;
    let (mut sources, _fallback, _invalid) = load_market_sources(paths)?;
    let action = if let Some(existing) = sources.iter_mut().find(|item| item.id == normalized.id) {
        *existing = normalized;
        "updated"
    } else {
        sources.push(normalized);
        "added"
    };
    let write = save_market_sources(paths, &sources, dry_run)?;
    Ok((action.to_string(), write))
}

pub fn remove_market_source(
    paths: &AppPaths,
    id: &str,
    dry_run: bool,
) -> Result<Option<YamlWriteResult>, AppError> {
    let (mut sources, _fallback, _invalid) = load_market_sources(paths)?;
    let before = sources.len();
    sources.retain(|source| source.id != id);
    if sources.len() == before {
        return Ok(None);
    }
    save_market_sources(paths, &sources, dry_run).map(Some)
}

pub fn settings_view(config: &serde_json::Value) -> BTreeMap<String, serde_json::Value> {
    config
        .get("settings")
        .and_then(serde_json::Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default()
}
