//! Platform foundation for Skill MCP Studio v1.0.
//!
//! This crate owns filesystem safety, atomic writes, transactions, locks,
//! permissions, deterministic time and hashing. Higher layers never perform
//! direct write I/O without going through these primitives.

pub mod fs_atomic;
pub mod hash;
pub mod http;
pub mod links;
pub mod lock;
pub mod log;
pub mod paths;
pub mod permissions;
pub mod process;
pub mod secrets;
pub mod ssrf;
pub mod test_env;
pub mod time;
pub mod transaction;

pub use fs_atomic::{
    AlwaysReject, AlwaysVerify, AtomicFileStore, AtomicWriteOptions, FileMode, FnVerifyPolicy,
    VerifyPolicy, WriteReceipt,
};
pub use hash::{is_lower_sha256_hex, sha256_bytes, sha256_file};
pub use http::{
    HttpClient, HttpClientProfile, HttpRequest, HttpResponse, HttpStreamResponse, ReqwestHttpClient,
};
pub use lock::FileLock;
pub use log::{
    read_jsonl_compatible, SafeJsonlLog, SafeLogEvent, SafeLogRecord, MAX_LOG_BYTES, MAX_LOG_FILES,
};
pub use paths::{AllowedRoots, PathPolicy, SymlinkPolicy};
pub use process::{
    build_npx_skills_args, build_pnpm_args, check_tool_version, parse_version, resolve_executable,
    validate_minimum_version, validate_npm_package_spec, validate_npx_skills_fallback, EnvPolicy,
    PnpmAction, ProcessHandle, ProcessOutput, ProcessRunner, ProcessSpec, RequiredTool,
    SystemProcessRunner, GIT_MIN_VERSION, PNPM_MIN_VERSION, SKILLS_PACKAGE_SPEC,
};
pub use secrets::{
    classify_keyring_error, generate_secret_value, get_or_create_secret, KeyringSecretStore,
    SecretFileStore, SecretKey, SecretStore, SecretValue,
};
pub use sms_contracts::backup::BackupRecord;
pub use sms_contracts::paths::{PathGrantToken, PolicyPath, SelectedPath};
pub use sms_contracts::secrets::SecretState;
pub use ssrf::{
    resolve_host_for_policy, resolve_ips, resolve_redirect_target, validate_http_url, validate_ip,
    DnsPolicy, DnsResolver, ProxyPolicy, RedirectPolicy, SsrfPolicy, SystemDnsResolver,
};
pub use test_env::{
    CanaryGuard, FakeHttpClient, FakeProcessRunner, FakeSecretStore, ProcessEnv, TestEnvironment,
};
pub use time::{Clock, FakeClock, SystemClock};
pub use tokio_util::sync::CancellationToken;
pub use transaction::{
    FaultPlan, FileTransaction, RecoveryOutcome, TransactionEntry, TransactionLog,
    TransactionState, TransactionWrite,
};
