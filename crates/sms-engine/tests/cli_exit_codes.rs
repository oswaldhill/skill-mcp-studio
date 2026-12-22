use sms_contracts::{AppError, ErrorCode};
use sms_engine::cli::exit_code::{ai_confirmation_denied, for_app_error};

#[test]
fn normalized_exit_code_matrix() {
    for code in [
        ErrorCode::InvalidArgument,
        ErrorCode::UnsupportedFormat,
        ErrorCode::ConfigError,
        ErrorCode::ExecutionError,
        ErrorCode::NetworkError,
        ErrorCode::CredentialDenied,
        ErrorCode::IntegrityMismatch,
        ErrorCode::SnapshotCorrupt,
    ] {
        assert_eq!(
            for_app_error(&AppError::new(code, "x")).code(),
            2,
            "{code:?}"
        );
    }
    for code in [
        ErrorCode::StalePreview,
        ErrorCode::IncompatibleUsageSince,
        ErrorCode::BlockedPolicy,
    ] {
        assert_eq!(
            for_app_error(&AppError::new(code, "x")).code(),
            1,
            "{code:?}"
        );
    }
    assert_eq!(
        ai_confirmation_denied(&AppError::new(ErrorCode::BlockedPolicy, "denied")).code(),
        2
    );
}
