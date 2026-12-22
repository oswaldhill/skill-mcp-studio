//! Stable v1.0 CLI exit-code mapping.

use sms_contracts::{AppError, ErrorCode, OperationReceipt, ReceiptStatus};

pub const EXIT_OK: i32 = 0;
pub const EXIT_FINDINGS: i32 = 1;
pub const EXIT_ERROR: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliExit(pub i32);

impl CliExit {
    pub const SUCCESS: Self = Self(EXIT_OK);
    pub const FINDINGS_OR_PARTIAL: Self = Self(EXIT_FINDINGS);
    pub const ERROR: Self = Self(EXIT_ERROR);

    pub const fn code(self) -> i32 {
        self.0
    }

    pub const fn is_success(self) -> bool {
        self.0 == EXIT_OK
    }
}

/// Map a typed application error to the v1.0 CLI contract.
///
/// Safety blocks, stale previews and usage incompatibilities are reported as
/// findings/partial failures (1). Argument, format, configuration, I/O,
/// integrity, corrupt-state and network failures are execution errors (2).
pub fn for_app_error(error: &AppError) -> CliExit {
    match error.code {
        ErrorCode::StalePreview | ErrorCode::IncompatibleUsageSince | ErrorCode::BlockedPolicy => {
            CliExit::FINDINGS_OR_PARTIAL
        }
        ErrorCode::InvalidArgument
        | ErrorCode::UnsupportedFormat
        | ErrorCode::ConfigError
        | ErrorCode::ExecutionError
        | ErrorCode::NetworkError
        | ErrorCode::CredentialDenied
        | ErrorCode::IntegrityMismatch
        | ErrorCode::SnapshotCorrupt => CliExit::ERROR,
    }
}

/// A successful or no-op receipt exits 0; a partial/blocked write exits 1;
/// a fully failed write exits 2.
pub fn for_receipt(receipt: &OperationReceipt) -> CliExit {
    match receipt.status {
        ReceiptStatus::Succeeded | ReceiptStatus::Unchanged | ReceiptStatus::Planned => {
            CliExit::SUCCESS
        }
        ReceiptStatus::Partial | ReceiptStatus::Blocked => CliExit::FINDINGS_OR_PARTIAL,
        ReceiptStatus::Failed => CliExit::ERROR,
    }
}

/// AI consent-required and confirmation-rejection paths are non-interactive
/// policy failures with exit code 2, even though generic policy blocks map to 1.
pub fn ai_confirmation_denied(_error: &AppError) -> CliExit {
    CliExit::ERROR
}

#[cfg(test)]
mod tests {
    use super::*;
    use sms_contracts::{OperationTargetReceipt, Sensitivity, VerificationState};

    fn receipt(status: ReceiptStatus) -> OperationReceipt {
        OperationReceipt {
            action: "test".into(),
            backup: None,
            changed: Vec::new(),
            id: "r1".into(),
            items: Vec::<OperationTargetReceipt>::new(),
            occurred_at: chrono::Utc::now(),
            recovery: None,
            sensitivity: Sensitivity::Public,
            status,
            targets: Vec::new(),
            verification: VerificationState::Verified,
        }
    }

    #[test]
    fn errors_map_to_documented_exit_codes() {
        let error = AppError::new(ErrorCode::NetworkError, "offline");
        assert_eq!(for_app_error(&error), CliExit::ERROR);
        let stale = AppError::new(ErrorCode::StalePreview, "changed");
        assert_eq!(for_app_error(&stale), CliExit::FINDINGS_OR_PARTIAL);
        let unsupported = AppError::new(ErrorCode::UnsupportedFormat, "csv");
        assert_eq!(for_app_error(&unsupported).code(), 2);
    }

    #[test]
    fn receipts_map_to_success_partial_and_error() {
        assert_eq!(for_receipt(&receipt(ReceiptStatus::Succeeded)).code(), 0);
        assert_eq!(for_receipt(&receipt(ReceiptStatus::Unchanged)).code(), 0);
        assert_eq!(for_receipt(&receipt(ReceiptStatus::Planned)).code(), 0);
        assert_eq!(for_receipt(&receipt(ReceiptStatus::Partial)).code(), 1);
        assert_eq!(for_receipt(&receipt(ReceiptStatus::Blocked)).code(), 1);
        assert_eq!(for_receipt(&receipt(ReceiptStatus::Failed)).code(), 2);
    }
}
