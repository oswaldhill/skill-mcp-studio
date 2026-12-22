//! Argument-array command construction and execution abstraction used by
//! repository automation. No code path builds a shell command line.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const HOOK_GIT_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
    "GIT_NAMESPACE",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    pub env_remove: BTreeSet<String>,
    pub stdin: Option<Vec<u8>>,
}

impl CommandSpec {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            env_remove: BTreeSet::new(),
            stdin: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(mut self, directory: impl Into<PathBuf>) -> Self {
        self.cwd = Some(directory.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }

    pub fn env_remove(mut self, key: impl Into<String>) -> Self {
        self.env_remove.insert(key.into());
        self
    }

    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
    }

    pub fn remove_git_hook_env(mut self) -> Self {
        for key in HOOK_GIT_ENV_VARS {
            self.env_remove.insert((*key).to_string());
        }
        self
    }

    pub fn display(&self) -> String {
        let mut parts = vec![self.program.clone()];
        parts.extend(self.args.iter().cloned());
        parts.join(" ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub success: bool,
}

impl CommandOutput {
    pub fn success() -> Self {
        Self {
            status: Some(0),
            stdout: Vec::new(),
            stderr: Vec::new(),
            success: true,
        }
    }

    pub fn success_with_stdout(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            status: Some(0),
            stdout: stdout.into(),
            stderr: Vec::new(),
            success: true,
        }
    }

    pub fn failure(code: i32, stderr: impl Into<Vec<u8>>) -> Self {
        Self {
            status: Some(code),
            stdout: Vec::new(),
            stderr: stderr.into(),
            success: false,
        }
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    pub fn combined_text(&self) -> String {
        let mut output = self.stdout_text();
        if !output.is_empty() && !self.stderr.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&self.stderr_text());
        output
    }
}

pub trait Executor {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, String>;
}

impl<F> Executor for F
where
    F: Fn(&CommandSpec) -> Result<CommandOutput, String>,
{
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, String> {
        self(spec)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemExecutor;

impl Executor for SystemExecutor {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, String> {
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if spec.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        for (key, value) in &spec.env {
            command.env(key, value);
        }
        for key in &spec.env_remove {
            command.env_remove(key);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("无法启动 {}（{error}）", spec.display()))?;
        let writer = if let Some(bytes) = &spec.stdin {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| format!("无法打开 {} 的 stdin", spec.display()))?;
            let payload = bytes.clone();
            Some(std::thread::spawn(move || {
                let _ = stdin.write_all(&payload);
            }))
        } else {
            None
        };
        let output = child
            .wait_with_output()
            .map_err(|error| format!("等待 {} 结束失败（{error}）", spec.display()))?;
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        Ok(CommandOutput {
            status: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
            success: output.status.success(),
        })
    }
}

pub fn run_checked<R: Executor + ?Sized>(
    runner: &R,
    spec: &CommandSpec,
    tool_label: &str,
) -> Result<CommandOutput, String> {
    let output = runner.run(spec).map_err(|error| {
        format!(
            "缺少或无法执行审计/构建工具 {tool_label}（{}）：{error}",
            spec.display()
        )
    })?;
    if output.success {
        Ok(output)
    } else {
        Err(format!(
            "{tool_label} 执行失败（退出码 {:?}）：{}",
            output.status,
            output.combined_text().trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_git_hook_env_covers_required_variables() {
        let spec = CommandSpec::new("cargo").remove_git_hook_env();
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
        ] {
            assert!(spec.env_remove.contains(key), "missing {key}");
        }
    }
}
