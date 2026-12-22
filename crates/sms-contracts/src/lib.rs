//! Pure shared contracts for Skill MCP Studio v1.0.
//!
//! This crate contains only DTOs, enums, error models and object-safe ports.
//! It performs no filesystem, network or secret-store I/O.

pub mod ai;
pub mod backup;
pub mod cleanup;
pub mod commands;
pub mod diagnostics;
pub mod error;
pub mod legacy;
pub mod paths;
pub mod receipt;
pub mod secrets;
pub mod snapshot;

pub use ai::*;
pub use backup::*;
pub use cleanup::*;
pub use commands::*;
pub use diagnostics::*;
pub use error::*;
pub use legacy::*;
pub use paths::*;
pub use receipt::*;
pub use secrets::*;
pub use snapshot::*;

/// Every schema DTO name defined in `crates/sms-contracts`, sorted.
pub fn contract_type_names() -> Vec<&'static str> {
    let mut names = Vec::new();
    names.extend_from_slice(error::ERROR_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(paths::PATHS_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(secrets::SECRETS_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(legacy::LEGACY_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(receipt::RECEIPT_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(cleanup::CLEANUP_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(backup::BACKUP_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(diagnostics::DIAGNOSTICS_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(snapshot::SNAPSHOT_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(ai::AI_CONTRACT_TYPE_NAMES);
    names.extend_from_slice(commands::COMMANDS_CONTRACT_TYPE_NAMES);
    names.sort_unstable();
    names
}

/// Compile-time assertion that every schema DTO referenced by the contract
/// registry is actually defined in this crate.
#[doc(hidden)]
pub fn assert_all_contract_types_exist() {
    error::assert_error_contract_types_exist();
    paths::assert_paths_contract_types_exist();
    secrets::assert_secrets_contract_types_exist();
    legacy::assert_legacy_contract_types_exist();
    receipt::assert_receipt_contract_types_exist();
    cleanup::assert_cleanup_contract_types_exist();
    backup::assert_backup_contract_types_exist();
    diagnostics::assert_diagnostics_contract_types_exist();
    snapshot::assert_snapshot_contract_types_exist();
    ai::assert_ai_contract_types_exist();
    commands::assert_commands_contract_types_exist();
}
