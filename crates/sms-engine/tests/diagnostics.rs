use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use sms_contracts::{AppError, ExternalToolState};
use sms_engine::diagnostics::{
    collect_external_tool_status, collect_external_tool_status_for_language,
    collect_external_tool_status_with_language, verify_embedded_tool_policy, ExternalToolInputs,
};
use sms_foundation::{CancellationToken, ProcessHandle, ProcessOutput, ProcessRunner, ProcessSpec};

struct ScriptedRunner {
    replies: Mutex<VecDeque<Result<(i32, String), AppError>>>,
    seen: Mutex<Vec<ProcessSpec>>,
}

#[async_trait]
impl ProcessRunner for ScriptedRunner {
    async fn run(
        &self,
        spec: ProcessSpec,
        _cancel: CancellationToken,
    ) -> Result<ProcessOutput, AppError> {
        self.seen.lock().unwrap().push(spec.clone());
        match self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok((0, String::new())))
        {
            Ok((code, stdout)) => Ok(ProcessOutput {
                status: Some(code),
                stdout: stdout.into_bytes(),
                stderr: Vec::new(),
                duration: Duration::from_millis(1),
                truncated: false,
            }),
            Err(error) => Err(error),
        }
    }

    async fn spawn(
        &self,
        _spec: ProcessSpec,
        _cancel: CancellationToken,
    ) -> Result<ProcessHandle, AppError> {
        unreachable!("status probe uses run")
    }
}

#[tokio::test]
async fn missing_and_old_tools_are_reported_without_blocking() {
    verify_embedded_tool_policy().unwrap();
    let current = sms_engine::version::current();
    let current_json = format!(
        r#"{{"version":"{}","build":{}}}"#,
        current.version, current.build
    );
    let runner = ScriptedRunner {
        replies: Mutex::new(VecDeque::from([
            Ok((0, current_json)),
            Ok((0, "git version 2.25.0".into())),
            Ok((0, "10.9.9".into())),
            Ok((0, "7.1.0".into())),
        ])),
        seen: Mutex::new(Vec::new()),
    };
    let inputs = ExternalToolInputs {
        internal_cli: Some("/opt/sms/binaries/skill-mcp-studio-cli".into()),
        git: Some("/usr/bin/git".into()),
        node: None,
        npx: Some("/usr/bin/npx".into()),
        pnpm: Some("/usr/bin/pnpm".into()),
    };
    let status = collect_external_tool_status(&runner, &inputs, CancellationToken::new()).await;
    let by_id = |id: &str| status.tools.iter().find(|tool| tool.id == id).unwrap();
    assert_eq!(by_id("internal_cli").state, ExternalToolState::Available);
    assert_eq!(by_id("git").state, ExternalToolState::TooOld);
    assert_eq!(by_id("node").state, ExternalToolState::Missing);
    assert_eq!(by_id("npx").state, ExternalToolState::Available);
    assert_eq!(by_id("npx").version.as_deref(), Some("10.9.9"));
    assert_eq!(by_id("npx").minimum_version.as_deref(), Some("9.0.0"));
    assert_eq!(
        by_id("npx").expected_package.as_deref(),
        Some("skills@1.12.1")
    );
    assert_eq!(by_id("pnpm").state, ExternalToolState::TooOld);
}

#[tokio::test]
async fn external_tool_status_localizes_labels_and_messages() {
    let runner = ScriptedRunner {
        replies: Mutex::new(VecDeque::new()),
        seen: Mutex::new(Vec::new()),
    };
    let inputs = ExternalToolInputs::default();
    let status =
        collect_external_tool_status_for_language(&runner, &inputs, CancellationToken::new(), "en")
            .await;
    let internal = status
        .tools
        .iter()
        .find(|tool| tool.id == "internal_cli")
        .unwrap();
    assert_eq!(internal.label, "Bundled CLI");
    assert!(status
        .tools
        .iter()
        .all(|tool| tool.message.as_deref() == Some("Executable not found")));
    for tool in &status.tools {
        assert!(
            !tool
                .label
                .chars()
                .chain(tool.message.as_deref().unwrap_or("").chars())
                .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)),
            "English tool status leaked Chinese: {} / {:?}",
            tool.label,
            tool.message
        );
    }

    let cancel = CancellationToken::new();
    cancel.cancel();
    let cancelled =
        collect_external_tool_status_for_language(&runner, &inputs, cancel, "en-US").await;
    assert!(cancelled
        .tools
        .iter()
        .all(|tool| tool.message.as_deref() == Some("Cancelled")));
}

#[tokio::test]
async fn external_tool_messages_follow_the_selected_language() {
    let current = sms_engine::version::current();
    let current_json = format!(
        r#"{{"version":"{}","build":{}}}"#,
        current.version, current.build
    );
    let runner = ScriptedRunner {
        replies: Mutex::new(VecDeque::from([
            Ok((0, current_json)),
            Ok((0, "git version 2.25.0".into())),
            Ok((0, "not-a-version".into())),
            Ok((0, "7.1.0".into())),
        ])),
        seen: Mutex::new(Vec::new()),
    };
    let inputs = ExternalToolInputs {
        internal_cli: Some("/opt/sms/binaries/skill-mcp-studio-cli".into()),
        git: Some("/usr/bin/git".into()),
        node: None,
        npx: Some("/usr/bin/npx".into()),
        pnpm: Some("/usr/bin/pnpm".into()),
    };
    let status = collect_external_tool_status_with_language(
        &runner,
        &inputs,
        CancellationToken::new(),
        true,
    )
    .await;
    let by_id = |id: &str| status.tools.iter().find(|tool| tool.id == id).unwrap();
    assert_eq!(by_id("internal_cli").label, "Bundled CLI");
    assert!(by_id("git")
        .message
        .as_deref()
        .is_some_and(|message| message.contains("Requires Git 2.30.0 or newer")));
    assert_eq!(
        by_id("node").message.as_deref(),
        Some("Executable not found")
    );
    assert_eq!(
        by_id("npx").message.as_deref(),
        Some("Could not parse the tool version")
    );
    assert!(by_id("pnpm")
        .message
        .as_deref()
        .is_some_and(|message| message.contains("Requires pnpm 8.0.0 or newer")));
}
