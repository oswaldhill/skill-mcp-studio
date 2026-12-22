//! CLI compatibility envelopes.

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CliEnvelope {
    pub cancelled: bool,
    pub code: i32,
    pub stderr: String,
    pub stdout: String,
}

/// In-process result shared by the CLI compatibility layer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CliRunOutcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub cancelled: bool,
}

impl From<CliRunOutcome> for CliEnvelope {
    fn from(outcome: CliRunOutcome) -> Self {
        Self {
            code: outcome.code,
            stdout: outcome.stdout,
            stderr: outcome.stderr,
            cancelled: outcome.cancelled,
        }
    }
}

#[doc(hidden)]
pub const LEGACY_CONTRACT_TYPE_NAMES: &[&str] = &["CliEnvelope"];

#[doc(hidden)]
pub fn assert_legacy_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<CliEnvelope>();
}
