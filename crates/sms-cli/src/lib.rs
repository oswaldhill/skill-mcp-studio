//! Thin CLI entry point. All parsing, dispatch and domain orchestration lives
//! in `sms-engine`; this crate only adapts process stdio and exit codes.
//!
//! On Windows, output attached to a console is written with `WriteConsoleW` so
//! Unicode error text does not depend on the active OEM/ANSI code page.
//! Redirected stdout/stderr remain UTF-8 for pipes and files.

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
    emit_native(&outcome);
    outcome.code
}

fn emit_native(outcome: &CliRunOutcome) {
    #[cfg(windows)]
    {
        emit_windows_stream(
            windows_sys::Win32::System::Console::STD_OUTPUT_HANDLE,
            &outcome.stdout,
        );
        emit_windows_stream(
            windows_sys::Win32::System::Console::STD_ERROR_HANDLE,
            &outcome.stderr,
        );
    }
    #[cfg(not(windows))]
    {
        let mut stdout = std::io::stdout();
        let mut stderr = std::io::stderr();
        emit(outcome, &mut stdout, &mut stderr);
    }
}

#[cfg(windows)]
fn emit_windows_stream(which: u32, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(handle) = console_handle(which) {
        write_console(handle, text);
        return;
    }
    if which == windows_sys::Win32::System::Console::STD_OUTPUT_HANDLE {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
    } else {
        let mut stderr = std::io::stderr().lock();
        let _ = stderr.write_all(text.as_bytes());
        let _ = stderr.flush();
    }
}

#[cfg(windows)]
fn console_handle(which: u32) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle};

    let handle = unsafe { GetStdHandle(which) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut mode = 0u32;
    if unsafe { GetConsoleMode(handle, &mut mode) } == 0 {
        return None;
    }
    Some(handle)
}

#[cfg(windows)]
fn write_console(handle: windows_sys::Win32::Foundation::HANDLE, text: &str) {
    use windows_sys::Win32::System::Console::WriteConsoleW;

    let units: Vec<u16> = text.encode_utf16().collect();
    let mut offset = 0usize;
    while offset < units.len() {
        let chunk_len = (units.len() - offset).min(16_384);
        let mut written = 0u32;
        let ok = unsafe {
            WriteConsoleW(
                handle,
                units[offset..].as_ptr(),
                chunk_len as u32,
                &mut written,
                std::ptr::null(),
            )
        };
        if ok == 0 || written == 0 {
            return;
        }
        offset += written as usize;
    }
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

    #[test]
    fn redirected_output_preserves_utf8_chinese_error_text() {
        let outcome = CliRunOutcome {
            code: 2,
            stdout: String::new(),
            stderr: "错误：无法创建 junction".to_string(),
            cancelled: false,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        emit(&outcome, &mut stdout, &mut stderr);
        assert!(stdout.is_empty());
        assert_eq!(stderr, "错误：无法创建 junction".as_bytes());
    }
}
