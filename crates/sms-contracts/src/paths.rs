//! Path capabilities, selection grants and typed path sources.

/// Backend-internal path capability. It is intentionally not serializable and
/// cannot be deserialized from arbitrary JSON.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PolicyPath(std::path::PathBuf);

impl PolicyPath {
    #[doc(hidden)]
    pub fn from_backend_path(path: std::path::PathBuf) -> Self {
        Self(path)
    }

    pub fn as_path(&self) -> &std::path::Path {
        &self.0
    }

    pub fn as_str(&self) -> Option<&str> {
        self.0.to_str()
    }
}

/// Opaque short-lived grant token issued by `select_path`.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct PathGrantToken(String);

impl PathGrantToken {
    #[doc(hidden)]
    pub fn from_registry_value(value: String) -> Self {
        Self(value)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for PathGrantToken {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum PathGrantMode {
    #[serde(rename = "file")]
    File,
    #[serde(rename = "directory")]
    Directory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum PathScope {
    #[serde(rename = "app_data")]
    AppData,
    #[serde(rename = "unified_skills")]
    UnifiedSkills,
    #[serde(rename = "client_config")]
    ClientConfig,
    #[serde(rename = "dsh_profiles")]
    DshProfiles,
    #[serde(rename = "backup_dir")]
    BackupDir,
    #[serde(rename = "user_selected_root")]
    UserSelectedRoot,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ToolPathValue {
    #[serde(rename = "path")]
    Path(PathGrantToken),
    #[serde(rename = "command")]
    Command(String),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RulesSource {
    #[serde(rename = "content")]
    Content(String),
    #[serde(rename = "file")]
    File(PathGrantToken),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExportConfigTarget {
    #[serde(rename = "path")]
    Path(PathGrantToken),
    #[serde(rename = "icloud")]
    ICloud,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ImportConfigSource {
    #[serde(rename = "path")]
    Path(PathGrantToken),
    #[serde(rename = "icloud")]
    ICloud,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectPathRequest {
    pub mode: PathGrantMode,
    pub scope: PathScope,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SelectPathResponse {
    pub selected: Option<SelectedPath>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SelectedPath {
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub label: String,
    pub scope: PathScope,
    pub token: PathGrantToken,
}

#[doc(hidden)]
pub const PATHS_CONTRACT_TYPE_NAMES: &[&str] = &[
    "ExportConfigTarget",
    "ImportConfigSource",
    "PathGrantMode",
    "PathGrantToken",
    "PathScope",
    "PolicyPath",
    "RulesSource",
    "SelectPathRequest",
    "SelectPathResponse",
    "SelectedPath",
    "ToolPathValue",
];

#[doc(hidden)]
pub fn assert_paths_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<ExportConfigTarget>();
    assert_type::<ImportConfigSource>();
    assert_type::<PathGrantMode>();
    assert_type::<PathGrantToken>();
    assert_type::<PathScope>();
    assert_type::<PolicyPath>();
    assert_type::<RulesSource>();
    assert_type::<SelectPathRequest>();
    assert_type::<SelectPathResponse>();
    assert_type::<SelectedPath>();
    assert_type::<ToolPathValue>();
}
