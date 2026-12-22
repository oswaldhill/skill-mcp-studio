//! Error codes and shared failure envelopes.

/// Typed error codes shared by the CLI, engine and Tauri boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ErrorCode {
    #[serde(rename = "invalid_argument")]
    InvalidArgument,
    #[serde(rename = "unsupported_format")]
    UnsupportedFormat,
    #[serde(rename = "config_error")]
    ConfigError,
    #[serde(rename = "execution_error")]
    ExecutionError,
    #[serde(rename = "network_error")]
    NetworkError,
    #[serde(rename = "stale_preview")]
    StalePreview,
    #[serde(rename = "incompatible_usage_since")]
    IncompatibleUsageSince,
    #[serde(rename = "credential_denied")]
    CredentialDenied,
    #[serde(rename = "integrity_mismatch")]
    IntegrityMismatch,
    #[serde(rename = "snapshot_corrupt")]
    SnapshotCorrupt,
    #[serde(rename = "blocked_policy")]
    BlockedPolicy,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid_argument",
            Self::UnsupportedFormat => "unsupported_format",
            Self::ConfigError => "config_error",
            Self::ExecutionError => "execution_error",
            Self::NetworkError => "network_error",
            Self::StalePreview => "stale_preview",
            Self::IncompatibleUsageSince => "incompatible_usage_since",
            Self::CredentialDenied => "credential_denied",
            Self::IntegrityMismatch => "integrity_mismatch",
            Self::SnapshotCorrupt => "snapshot_corrupt",
            Self::BlockedPolicy => "blocked_policy",
        }
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: Vec::new(),
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.details.push(detail.into());
        self
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if !self.details.is_empty() {
            write!(f, " ({})", self.details.join("; "))?;
        }
        Ok(())
    }
}

impl std::error::Error for AppError {}

/// Process exit code mapping shared by CLI and legacy envelopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum ExitCode {
    Success = 0,
    FindingsOrPartial = 1,
    ExecutionError = 2,
}

impl ExitCode {
    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

impl From<ExitCode> for i32 {
    fn from(value: ExitCode) -> Self {
        value.as_i32()
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AppError {
    pub code: ErrorCode,
    pub details: Vec<String>,
    pub message: String,
}

#[doc(hidden)]
pub const ERROR_CONTRACT_TYPE_NAMES: &[&str] = &["AppError", "ErrorCode"];

#[doc(hidden)]
pub fn assert_error_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<AppError>();
    assert_type::<ErrorCode>();
}
