//! Secret resolution state shared by storage adapters and DTOs.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SecretState {
    #[serde(rename = "present")]
    Present,
    #[serde(rename = "missing")]
    Missing,
    #[serde(rename = "access_denied")]
    AccessDenied,
    #[serde(rename = "timeout")]
    Timeout,
    #[serde(rename = "backend_error")]
    BackendError,
}

#[doc(hidden)]
pub const SECRETS_CONTRACT_TYPE_NAMES: &[&str] = &["SecretState"];

#[doc(hidden)]
pub fn assert_secrets_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<SecretState>();
}
