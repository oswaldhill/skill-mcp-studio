//! Thin CLI entry point. All parsing, dispatch and domain orchestration lives
//! in `sms-engine`; this crate only adapts process stdio and exit codes.

use std::io::Write;

use sms_contracts::CliRunOutcome;

/// Execute pre-parsed arguments against explicit writers.
pub fn execute(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let outcome = sms_engine::cli::run_args(args);
    emit(&outcome, stdout, stderr);
    outcome.code
}

/// Execute arguments from the current process environment.
pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = sms_engine::cli::run_args(&args);
    emit(&outcome, &mut std::io::stdout(), &mut std::io::stderr());
    outcome.code
}

fn emit(outcome: &CliRunOutcome, stdout: &mut dyn Write, stderr: &mut dyn Write) {
    if !outcome.stdout.is_empty() {
        let _ = stdout.write_all(outcome.stdout.as_bytes());
        let _ = stdout.flush();
    }
    if !outcome.stderr.is_empty() {
        let _ = stderr.write_all(outcome.stderr.as_bytes());
        let _ = stderr.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execute_returns_outcome_code_and_writes_streams() {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = execute(&["--version".to_string()], &mut stdout, &mut stderr);
        assert_eq!(code, 0);
        assert!(stderr.is_empty());
        let value: serde_json::Value = serde_json::from_slice(&stdout).unwrap();
        assert_eq!(value["semver_ok"], true);
    }
}
