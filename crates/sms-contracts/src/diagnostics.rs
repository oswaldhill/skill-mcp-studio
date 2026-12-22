//! Diagnostic probes, endpoint checks and external tool status.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ExternalToolState {
    #[serde(rename = "available")]
    Available,
    #[serde(rename = "missing")]
    Missing,
    #[serde(rename = "too_old")]
    TooOld,
    #[serde(rename = "unverified")]
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ProbeStatus {
    #[serde(rename = "ok")]
    Ok,
    #[serde(rename = "warning")]
    Warning,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "unverified")]
    Unverified,
    #[serde(rename = "skipped")]
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProbeDescriptor {
    pub id: String,
    pub label: String,
    pub layer: String,
    pub requires_network: bool,
    pub read_only: bool,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiagnosticProbeResult {
    pub id: String,
    pub status: ProbeStatus,
    pub summary: String,
    pub details: Vec<String>,
    pub duration_ms: u64,
    pub checked_at: chrono::DateTime<chrono::Utc>,
}

pub trait DiagnosticProbe: Send + Sync {
    fn probes(&self) -> Vec<ProbeDescriptor>;
    fn run_probe(&self, id: &str) -> Result<DiagnosticProbeResult, crate::error::AppError>;
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DiagnosticCheck {
    pub detail: String,
    pub fixable: bool,
    pub id: String,
    pub layer: String,
    pub level: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DiagnosticReport {
    pub checks: Vec<DiagnosticCheck>,
    pub generated_at: chrono::DateTime<chrono::Utc>,
    pub groups: Vec<UiDiagnosticGroup>,
    pub verdict: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsRequest {
    pub layers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EndpointProbeResult {
    pub checked_at: Option<chrono::DateTime<chrono::Utc>>,
    pub error: Option<String>,
    pub http_status: Option<u16>,
    pub key: String,
    pub latency_ms: Option<u64>,
    pub name: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EndpointProbeSummary {
    pub results: Vec<EndpointProbeResult>,
    pub summary: ProbeSummary,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExternalToolStatus {
    pub expected_package: Option<String>,
    pub feature: String,
    pub id: String,
    pub label: String,
    pub message: Option<String>,
    pub minimum_version: Option<String>,
    pub path: Option<String>,
    pub state: ExternalToolState,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExternalToolsStatus {
    pub generated_at: chrono::DateTime<chrono::Utc>,
    pub tools: Vec<ExternalToolStatus>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeRequest {
    pub endpoint_keys: Vec<String>,
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProbeSummary {
    pub failed: usize,
    pub not_run: usize,
    pub ok: usize,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UiDiagnosticGroup {
    pub checks: Vec<String>,
    pub count: usize,
    pub id: String,
    pub ok: bool,
}

#[doc(hidden)]
pub const DIAGNOSTICS_CONTRACT_TYPE_NAMES: &[&str] = &[
    "DiagnosticCheck",
    "DiagnosticReport",
    "DiagnosticsRequest",
    "EndpointProbeResult",
    "EndpointProbeSummary",
    "ExternalToolState",
    "ExternalToolStatus",
    "ExternalToolsStatus",
    "ProbeRequest",
    "ProbeSummary",
    "UiDiagnosticGroup",
];

#[doc(hidden)]
pub fn assert_diagnostics_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<DiagnosticCheck>();
    assert_type::<DiagnosticReport>();
    assert_type::<DiagnosticsRequest>();
    assert_type::<EndpointProbeResult>();
    assert_type::<EndpointProbeSummary>();
    assert_type::<ExternalToolState>();
    assert_type::<ExternalToolStatus>();
    assert_type::<ExternalToolsStatus>();
    assert_type::<ProbeRequest>();
    assert_type::<ProbeSummary>();
    assert_type::<UiDiagnosticGroup>();
}
