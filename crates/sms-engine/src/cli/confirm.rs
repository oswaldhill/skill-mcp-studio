//! Pure AI CLI confirmation-gate rules.
//!
//! Model commands never consume a pending consent or perform network I/O by
//! themselves. A TTY invocation may prompt, but only an explicit `y`/`yes`
//! allows the caller to invoke `confirm_ai_egress(..., dry_run = false)` once
//! in the same process.

use sms_contracts::{AiEgressConsent, AiEgressKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiCliDecision {
    /// Local validation only: no pending record, no prompt, no network.
    DryRun,
    /// No prompt is allowed and no network may be attempted.
    ConsentRequired,
    /// User explicitly declined, supplied empty input, or reached EOF.
    Cancelled,
    /// Same-process explicit confirmation; caller may consume the pending
    /// consent exactly once through `confirm_ai_egress`.
    Confirmed,
}

/// Decide what an AI remote CLI command may do without reading stdin unless
/// all interactive conditions are satisfied.
pub fn decide_ai_cli(
    dry_run: bool,
    stdin_is_tty: bool,
    stdout_is_tty: bool,
    no_interactive: bool,
    yes: bool,
    response: Option<&str>,
) -> AiCliDecision {
    if dry_run {
        return AiCliDecision::DryRun;
    }
    if !stdin_is_tty || !stdout_is_tty || no_interactive || yes {
        return AiCliDecision::ConsentRequired;
    }
    match response
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("y" | "yes") => AiCliDecision::Confirmed,
        _ => AiCliDecision::Cancelled,
    }
}

/// Human-readable prompt shown on stderr before a TTY confirmation. It lists
/// only non-secret summary fields; the request hash remains opaque.
pub fn render_ai_consent_prompt(consent: &AiEgressConsent) -> String {
    let kind = match consent.kind {
        AiEgressKind::Model => "模型外发",
        AiEgressKind::Tool => "联网工具",
    };
    let categories = if consent.data_categories.is_empty() {
        "（无）".to_string()
    } else {
        consent.data_categories.join("、")
    };
    let targets = if consent.network_targets.is_empty() {
        "（无）".to_string()
    } else {
        consent.network_targets.join("、")
    };
    let tools = if consent.tools.is_empty() {
        "（无）".to_string()
    } else {
        consent.tools.join("、")
    };
    format!(
        "{kind}\n  端点：{}\n  模型：{}\n  数据类别：{categories}\n  网络目标：{targets}\n  工具：{tools}\n  确认执行？[y/N] ",
        consent.model_endpoint, consent.model_name
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_never_prompts_or_confirms() {
        assert_eq!(
            decide_ai_cli(true, true, true, false, false, Some("yes")),
            AiCliDecision::DryRun
        );
    }

    #[test]
    fn non_tty_no_interactive_and_yes_never_prompt_or_confirm() {
        for (stdin, stdout, no_interactive, yes) in [
            (false, true, false, false),
            (true, false, false, false),
            (true, true, true, false),
            (true, true, false, true),
        ] {
            assert_eq!(
                decide_ai_cli(false, stdin, stdout, no_interactive, yes, Some("yes")),
                AiCliDecision::ConsentRequired
            );
        }
    }

    #[test]
    fn only_explicit_yes_on_tty_confirms() {
        for input in [Some("y"), Some("yes"), Some(" YES ")] {
            assert_eq!(
                decide_ai_cli(false, true, true, false, false, input),
                AiCliDecision::Confirmed
            );
        }
        for input in [None, Some(""), Some("n"), Some("no"), Some("maybe")] {
            assert_eq!(
                decide_ai_cli(false, true, true, false, false, input),
                AiCliDecision::Cancelled
            );
        }
    }
}
