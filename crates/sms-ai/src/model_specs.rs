use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sms_contracts::{AiModelSpec, AppError, ErrorCode};
use sms_foundation::paths::is_link_like;
use sms_foundation::paths::AppPaths;
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, FileMode};

pub const UNKNOWN_CONTEXT_WINDOW: u64 = 32_000;
pub const UNKNOWN_MAX_OUTPUT: u64 = 4_096;

const MAX_CACHE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub model: String,
    pub context_window: u64,
    pub max_output: u64,
    pub source: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub updated_at: Option<DateTime<Utc>>,
}

impl ModelSpec {
    pub fn to_contract(&self) -> AiModelSpec {
        AiModelSpec {
            context_window: self.context_window,
            max_output: self.max_output,
            model: self.model.clone(),
            source: self.source.clone(),
            updated_at: self.updated_at,
        }
    }

    pub fn pick_output_budget(&self) -> u64 {
        16_384_u64.min(self.max_output.div_euclid(8).max(1_024))
    }

    pub fn pick_input_budget(&self) -> u64 {
        self.context_window
            .saturating_mul(3)
            .div_euclid(5)
            .max(4_096)
    }

    pub fn estimate_chars(&self) -> usize {
        usize::try_from(self.pick_input_budget().saturating_mul(2)).unwrap_or(usize::MAX)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BuiltinModel {
    pub model: &'static str,
    pub context_window: u64,
    pub max_output: u64,
    pub source: &'static str,
}

pub const BUILTIN_MODELS: &[BuiltinModel] = &[
    BuiltinModel {
        model: "deepseek-v4.1-flash",
        context_window: 1_000_000,
        max_output: 393_216,
        source: "DeepSeek 官方",
    },
    BuiltinModel {
        model: "deepseek-v4.1-flash-1017",
        context_window: 1_000_000,
        max_output: 393_216,
        source: "DeepSeek 官方",
    },
    BuiltinModel {
        model: "deepseek-v4-pro",
        context_window: 1_000_000,
        max_output: 393_216,
        source: "DeepSeek 官方",
    },
    BuiltinModel {
        model: "deepseek-chat",
        context_window: 64_000,
        max_output: 8_192,
        source: "DeepSeek 官方",
    },
    BuiltinModel {
        model: "deepseek-coder",
        context_window: 64_000,
        max_output: 8_192,
        source: "DeepSeek 官方",
    },
    BuiltinModel {
        model: "deepseek-reasoner",
        context_window: 64_000,
        max_output: 64_000,
        source: "DeepSeek 官方",
    },
    BuiltinModel {
        model: "deepseek-v3",
        context_window: 64_000,
        max_output: 8_192,
        source: "DeepSeek 官方",
    },
    BuiltinModel {
        model: "deepseek-v3.1",
        context_window: 128_000,
        max_output: 8_192,
        source: "DeepSeek 官方",
    },
    BuiltinModel {
        model: "deepseek-v3.2",
        context_window: 128_000,
        max_output: 8_192,
        source: "DeepSeek 官方",
    },
    BuiltinModel {
        model: "gpt-4o",
        context_window: 128_000,
        max_output: 16_384,
        source: "OpenAI 官方",
    },
    BuiltinModel {
        model: "gpt-4o-mini",
        context_window: 128_000,
        max_output: 16_384,
        source: "OpenAI 官方",
    },
];

fn normalize_model(model: &str) -> String {
    model.trim().to_ascii_lowercase()
}

fn strip_date_suffix(model: &str) -> Option<&str> {
    let (prefix, suffix) = model.rsplit_once('-')?;
    if suffix.chars().all(|c| c.is_ascii_digit()) && matches!(suffix.len(), 4 | 6 | 8) {
        Some(prefix)
    } else {
        None
    }
}

pub fn builtin_spec(model: &str) -> Option<ModelSpec> {
    let key = normalize_model(model);
    if key.is_empty() {
        return None;
    }
    let mut matched = BUILTIN_MODELS
        .iter()
        .find(|entry| entry.model.eq_ignore_ascii_case(&key));
    if matched.is_none() {
        if let Some(trimmed) = strip_date_suffix(&key) {
            matched = BUILTIN_MODELS
                .iter()
                .find(|entry| entry.model.eq_ignore_ascii_case(trimmed));
        }
    }
    if matched.is_none() {
        matched = BUILTIN_MODELS
            .iter()
            .filter(|entry| key.starts_with(entry.model))
            .max_by_key(|entry| entry.model.len());
    }
    matched.map(|entry| ModelSpec {
        model: model.trim().to_string(),
        context_window: entry.context_window,
        max_output: entry.max_output,
        source: entry.source.to_string(),
        note: String::new(),
        updated_at: None,
    })
}

pub fn guess_from_name(model: &str) -> Option<ModelSpec> {
    let lowered = normalize_model(model);
    let mut k_match: Option<(u64, u64)> = None;
    let mut m_match: Option<(f64, u64)> = None;
    for token in lowered.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')) {
        if token.is_empty() {
            continue;
        }
        if let Some(prefix) = token.strip_suffix('k') {
            if (2..=4).contains(&prefix.len()) && prefix.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(value) = prefix.parse::<u64>() {
                    if (4..=2_000).contains(&value) {
                        let context = value.saturating_mul(1_000);
                        let max_output = 32_768_u64.min(context.div_euclid(8).max(4_096));
                        k_match = Some((context, max_output));
                    }
                }
            }
        } else if let Some(prefix) = token.strip_suffix('m') {
            if !prefix.is_empty()
                && prefix.chars().all(|c| c.is_ascii_digit() || c == '.')
                && prefix.matches('.').count() <= 1
            {
                if let Ok(value) = prefix.parse::<f64>() {
                    if (0.5..=10.0).contains(&value) {
                        let context = (value * 1_000_000.0).round() as u64;
                        let max_output = 32_768_u64.min(context.div_euclid(8).max(8_192));
                        m_match = Some((value, max_output));
                    }
                }
            }
        }
    }
    if let Some((context, max_output)) = k_match {
        return Some(ModelSpec {
            model: model.trim().to_string(),
            context_window: context,
            max_output,
            source: "name_inference".to_string(),
            note: "inferred from the model name; verify against official documentation".to_string(),
            updated_at: None,
        });
    }
    if let Some((value, max_output)) = m_match {
        return Some(ModelSpec {
            model: model.trim().to_string(),
            context_window: (value * 1_000_000.0).round() as u64,
            max_output,
            source: "name_inference".to_string(),
            note: "inferred from the model name; verify against official documentation".to_string(),
            updated_at: None,
        });
    }
    None
}

fn fallback_spec(model: &str) -> ModelSpec {
    ModelSpec {
        model: model.trim().to_string(),
        context_window: UNKNOWN_CONTEXT_WINDOW,
        max_output: UNKNOWN_MAX_OUTPUT,
        source: "fallback".to_string(),
        note: "conservative fallback for unknown models".to_string(),
        updated_at: None,
    }
}

fn apply_overrides(
    mut spec: ModelSpec,
    override_context: Option<u64>,
    override_output: Option<u64>,
) -> ModelSpec {
    if let Some(context) = override_context.filter(|value| *value > 0) {
        spec.context_window = context;
        if !spec.source.contains("config_override") {
            spec.source.push_str("+config_override");
        }
    }
    if let Some(output) = override_output.filter(|value| *value > 0) {
        spec.max_output = output;
        if !spec.source.contains("config_override") {
            spec.source.push_str("+config_override");
        }
    }
    spec
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSpec {
    context_window: u64,
    max_output: u64,
    #[serde(default)]
    source: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Clone)]
pub struct ModelSpecCatalog {
    paths: AppPaths,
    files: AtomicFileStore,
}

impl ModelSpecCatalog {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            files: AtomicFileStore::always(),
        }
    }

    pub fn with_files(paths: AppPaths, files: AtomicFileStore) -> Self {
        Self { paths, files }
    }

    pub fn cache_path(&self) -> PathBuf {
        self.paths.model_specs_cache_path()
    }

    fn cache_key(base_url: &str, model: &str) -> String {
        format!(
            "{}::{}",
            base_url.trim().trim_end_matches('/'),
            model.trim()
        )
    }

    fn load_cache(&self) -> BTreeMap<String, PersistedSpec> {
        let path = self.cache_path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            return BTreeMap::new();
        };
        if is_link_like(&metadata) || !metadata.is_file() || metadata.len() > MAX_CACHE_BYTES {
            return BTreeMap::new();
        }
        let Ok(bytes) = fs::read(&path) else {
            return BTreeMap::new();
        };
        serde_json::from_slice::<BTreeMap<String, PersistedSpec>>(&bytes).unwrap_or_default()
    }

    fn write_cache(&self, cache: &BTreeMap<String, PersistedSpec>) -> Result<(), AppError> {
        let path = self.cache_path();
        ensure_parent_dir(&path)?;
        let mut bytes = serde_json::to_vec_pretty(cache).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("cannot serialize model spec cache: {error}"),
            )
        })?;
        bytes.push(b'\n');
        self.files.atomic_write_with_options(
            &path,
            &bytes,
            FileMode::Exact(0o644),
            AtomicWriteOptions { backup: false },
        )?;
        Ok(())
    }

    pub fn get_cached(&self, base_url: &str, model: &str) -> Option<ModelSpec> {
        let cache = self.load_cache();
        let record = cache.get(&Self::cache_key(base_url, model))?;
        Some(ModelSpec {
            model: model.trim().to_string(),
            context_window: record.context_window,
            max_output: record.max_output,
            source: if record.source.is_empty() {
                "cache".to_string()
            } else {
                record.source.clone()
            },
            note: record.note.clone(),
            updated_at: record.updated_at,
        })
    }

    pub fn put_cached(
        &self,
        base_url: &str,
        model: &str,
        spec: &ModelSpec,
        dry_run: bool,
    ) -> Result<(), AppError> {
        if spec.context_window == 0 || spec.max_output == 0 {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "model context window and max output must be positive",
            ));
        }
        if dry_run {
            return Ok(());
        }
        let mut cache = self.load_cache();
        cache.insert(
            Self::cache_key(base_url, model),
            PersistedSpec {
                context_window: spec.context_window,
                max_output: spec.max_output,
                source: if spec.source.is_empty() {
                    "cache".to_string()
                } else {
                    spec.source.clone()
                },
                note: spec.note.clone(),
                updated_at: spec.updated_at,
            },
        );
        self.write_cache(&cache)
    }

    pub fn record_probe_result(
        &self,
        base_url: &str,
        model: &str,
        context_window: u64,
        updated_at: DateTime<Utc>,
        dry_run: bool,
    ) -> Result<ModelSpec, AppError> {
        if context_window == 0 {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "probed context window must be positive",
            ));
        }
        let max_output = 32_768_u64.min(context_window.div_euclid(8).max(4_096));
        let spec = ModelSpec {
            model: model.trim().to_string(),
            context_window,
            max_output,
            source: "probe_lower_bound".to_string(),
            note: "measured lower bound; verify official limits for exact capacity".to_string(),
            updated_at: Some(updated_at),
        };
        self.put_cached(base_url, model, &spec, dry_run)?;
        Ok(spec)
    }

    pub fn discover_local_detailed(
        &self,
        base_url: &str,
        model: &str,
        override_context: Option<u64>,
        override_output: Option<u64>,
    ) -> ModelSpec {
        let named = model.trim();
        if named.is_empty() {
            return apply_overrides(
                ModelSpec {
                    model: String::new(),
                    context_window: UNKNOWN_CONTEXT_WINDOW,
                    max_output: UNKNOWN_MAX_OUTPUT,
                    source: "fallback".to_string(),
                    note: "model is not configured".to_string(),
                    updated_at: None,
                },
                override_context,
                override_output,
            );
        }
        let spec = builtin_spec(named)
            .or_else(|| self.get_cached(base_url, named))
            .or_else(|| guess_from_name(named))
            .unwrap_or_else(|| fallback_spec(named));
        apply_overrides(spec, override_context, override_output)
    }

    pub fn discover_local(
        &self,
        base_url: &str,
        model: &str,
        override_context: Option<u64>,
        override_output: Option<u64>,
    ) -> AiModelSpec {
        self.discover_local_detailed(base_url, model, override_context, override_output)
            .to_contract()
    }
}

pub(crate) fn ensure_parent_dir(path: &Path) -> Result<(), AppError> {
    let parent = path.parent().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "target path has no parent directory",
        )
    })?;
    if !parent.exists() {
        fs::create_dir_all(parent).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot create parent directory: {error}"),
            )
        })?;
    }
    if !parent.is_dir() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "target parent is not a directory",
        ));
    }
    Ok(())
}
