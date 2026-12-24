use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use sms_contracts::{AppError, ErrorCode};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream,
};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;
use tokio::time::sleep;
use url::Url;

use crate::CancellationToken;

pub const SKILLS_PACKAGE_SPEC: &str = "skills@1.12.1";
pub const GIT_MIN_VERSION: (u64, u64, u64) = (2, 30, 0);
pub const PNPM_MIN_VERSION: (u64, u64, u64) = (8, 0, 0);

const DEFAULT_MAX_STDOUT: usize = 4 * 1024 * 1024;
const DEFAULT_MAX_STDERR: usize = 2 * 1024 * 1024;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, PartialEq, Eq)]
pub struct EnvPolicy {
    pub inherit: Vec<String>,
    pub set: BTreeMap<String, String>,
    pub remove: Vec<String>,
}

impl std::fmt::Debug for EnvPolicy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EnvPolicy")
            .field("inherit", &self.inherit)
            .field("set_keys", &self.set.keys().collect::<Vec<_>>())
            .field("remove", &self.remove)
            .finish()
    }
}

impl EnvPolicy {
    pub fn minimal() -> Self {
        Self {
            inherit: [
                "PATH",
                "PATHEXT",
                "HOME",
                "USERPROFILE",
                "SYSTEMROOT",
                "SYSTEMDRIVE",
                "COMSPEC",
                "HOMEDRIVE",
                "HOMEPATH",
                "APPDATA",
                "LOCALAPPDATA",
                "PROGRAMFILES",
                "PROGRAMFILES(X86)",
                "TEMP",
                "TMP",
                "LANG",
                "LC_ALL",
                "LANGUAGE",
                "TZ",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            set: BTreeMap::new(),
            remove: Vec::new(),
        }
    }

    pub fn clean() -> Self {
        Self {
            inherit: Vec::new(),
            set: BTreeMap::new(),
            remove: Vec::new(),
        }
    }

    pub fn with_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.set.insert(key.into(), value.into());
        self
    }

    pub fn validate(&self) -> Result<(), AppError> {
        let mut seen_inherit = BTreeSet::new();
        for key in &self.inherit {
            validate_env_key(key)?;
            let normalized = normalize_env_key(key);
            if !seen_inherit.insert(normalized.clone()) {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("duplicate inherited environment key: {key}"),
                ));
            }
        }
        let mut removed = BTreeSet::new();
        for key in &self.remove {
            validate_env_key(key)?;
            removed.insert(normalize_env_key(key));
        }
        for (key, value) in &self.set {
            validate_env_key(key)?;
            if value.contains('\0') {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("environment value contains NUL: {key}"),
                ));
            }
            if removed.contains(&normalize_env_key(key)) {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("environment key is both set and removed: {key}"),
                ));
            }
        }
        Ok(())
    }

    /// Resolve the child environment from a parent lookup without mutating process globals.
    pub fn resolve_env<F>(&self, parent: F) -> Result<BTreeMap<String, String>, AppError>
    where
        F: Fn(&str) -> Option<String>,
    {
        self.validate()?;
        let removed: BTreeSet<String> = self
            .remove
            .iter()
            .map(|key| normalize_env_key(key))
            .collect();
        let mut resolved = BTreeMap::new();
        for key in &self.inherit {
            if removed.contains(&normalize_env_key(key)) {
                continue;
            }
            if let Some(value) = parent(key) {
                if !value.contains('\0') {
                    resolved.insert(key.clone(), value);
                }
            }
        }
        for (key, value) in &self.set {
            resolved.retain(|existing, _| !env_keys_equal(existing, key));
            resolved.insert(key.clone(), value.clone());
        }
        Ok(resolved)
    }

    pub fn resolve_from_process(&self) -> Result<BTreeMap<String, String>, AppError> {
        self.resolve_env(|key| std::env::var(key).ok())
    }

    fn value(&self, key: &str) -> Option<String> {
        if self
            .remove
            .iter()
            .any(|removed| env_keys_equal(removed, key))
        {
            return None;
        }
        if let Some((_, value)) = self
            .set
            .iter()
            .find(|(candidate, _)| env_keys_equal(candidate, key))
        {
            return Some(value.clone());
        }
        self.inherit
            .iter()
            .any(|candidate| env_keys_equal(candidate, key))
            .then(|| std::env::var(key).ok())
            .flatten()
    }

    fn path_value(&self) -> Option<String> {
        self.value("PATH")
    }
}

fn normalize_env_key(key: &str) -> String {
    if cfg!(windows) {
        key.to_ascii_uppercase()
    } else {
        key.to_string()
    }
}

fn env_keys_equal(left: &str, right: &str) -> bool {
    normalize_env_key(left) == normalize_env_key(right)
}

fn validate_env_key(key: &str) -> Result<(), AppError> {
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("invalid environment key: {key:?}"),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ProcessSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: EnvPolicy,
    pub timeout: Duration,
    pub max_stdout: usize,
    pub max_stderr: usize,
    pub kill_on_drop: bool,
}

impl ProcessSpec {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: EnvPolicy::minimal(),
            timeout: Duration::from_secs(60),
            max_stdout: DEFAULT_MAX_STDOUT,
            max_stderr: DEFAULT_MAX_STDERR,
            kill_on_drop: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub duration: Duration,
    pub truncated: bool,
}

#[async_trait]
pub trait ProcessRunner: Send + Sync {
    async fn run(
        &self,
        spec: ProcessSpec,
        cancel: CancellationToken,
    ) -> Result<ProcessOutput, AppError>;

    async fn spawn(
        &self,
        spec: ProcessSpec,
        cancel: CancellationToken,
    ) -> Result<ProcessHandle, AppError>;
}

#[derive(Debug, Default)]
pub struct SystemProcessRunner;

impl SystemProcessRunner {
    pub fn new() -> Self {
        Self
    }

    fn prepare_command(spec: &ProcessSpec) -> Result<(PathBuf, Command), AppError> {
        spec.env.validate()?;
        let resolved = resolve_executable(
            &spec.program,
            &spec.env,
            spec.cwd.as_deref(),
            &default_search_dirs(&spec.env),
        )?;
        let mut command = Command::new(&resolved);
        command.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        command.env_clear();
        let mut env = spec.env.resolve_from_process()?;
        augment_tool_path(&resolved, &spec.program, &mut env);
        for (key, value) in env {
            command.env(key, value);
        }
        command.kill_on_drop(true);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.as_std_mut().process_group(0);
        }
        #[cfg(windows)]
        {
            command.creation_flags(CREATE_NO_WINDOW);
        }
        Ok((resolved, command))
    }
}

#[async_trait]
impl ProcessRunner for SystemProcessRunner {
    async fn run(
        &self,
        spec: ProcessSpec,
        cancel: CancellationToken,
    ) -> Result<ProcessOutput, AppError> {
        let handle = self.spawn(spec, cancel).await?;
        let deadline = handle.deadline;
        let mut handle = handle;
        handle.wait(deadline).await
    }

    async fn spawn(
        &self,
        spec: ProcessSpec,
        cancel: CancellationToken,
    ) -> Result<ProcessHandle, AppError> {
        let deadline = Instant::now() + spec.timeout;
        let started = Instant::now();
        let (resolved, mut command) = Self::prepare_command(&spec)?;
        let mut child = command.spawn().map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot spawn {}: {error}", resolved.display()),
            )
        })?;
        let pid = child.id().ok_or_else(|| {
            AppError::new(
                ErrorCode::ExecutionError,
                "spawned process did not expose a process id",
            )
        })?;
        let process_tree = ProcessTreeGuard::attach(pid, &child)?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().map(BufReader::new);
        let stderr = child.stderr.take().map(BufReader::new);
        Ok(ProcessHandle {
            inner: Some(ProcessInner::Real(Box::new(RealProcess {
                child,
                process_tree,
                pid,
                stdin,
                stdout,
                stderr,
            }))),
            cancel,
            deadline,
            started,
            stdout_buf: Vec::new(),
            stderr_buf: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            max_stdout: spec.max_stdout,
            max_stderr: spec.max_stderr,
            exit_status: None,
            _kill_on_drop: spec.kill_on_drop,
            _program: resolved,
        })
    }
}

struct RealProcess {
    child: Child,
    process_tree: ProcessTreeGuard,
    pid: u32,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<ChildStdout>>,
    stderr: Option<BufReader<ChildStderr>>,
}

struct ScriptedProcess {
    stdin: Option<DuplexStream>,
    stdout: Option<BufReader<DuplexStream>>,
    stderr: Option<BufReader<DuplexStream>>,
    tasks: Vec<JoinHandle<()>>,
    record: Arc<Mutex<ScriptedProcessRecord>>,
    exit_delay: Duration,
    exit_status: i32,
}

enum ProcessInner {
    Real(Box<RealProcess>),
    Scripted(ScriptedProcess),
}

pub struct ProcessHandle {
    inner: Option<ProcessInner>,
    cancel: CancellationToken,
    deadline: Instant,
    started: Instant,
    stdout_buf: Vec<u8>,
    stderr_buf: Vec<u8>,
    stdout_truncated: bool,
    stderr_truncated: bool,
    max_stdout: usize,
    max_stderr: usize,
    exit_status: Option<i32>,
    _kill_on_drop: bool,
    _program: PathBuf,
}

impl ProcessHandle {
    pub fn pid(&self) -> Option<u32> {
        match self.inner.as_ref() {
            Some(ProcessInner::Real(real)) => Some(real.pid),
            _ => None,
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub async fn write_stdin(&mut self, bytes: &[u8]) -> Result<(), AppError> {
        match self.inner.as_mut() {
            Some(ProcessInner::Real(real)) => {
                let stdin = real.stdin.as_mut().ok_or_else(|| {
                    AppError::new(ErrorCode::ExecutionError, "process stdin is closed")
                })?;
                stdin.write_all(bytes).await.map_err(process_io)?;
                stdin.flush().await.map_err(process_io)
            }
            Some(ProcessInner::Scripted(scripted)) => {
                let stdin = scripted.stdin.as_mut().ok_or_else(|| {
                    AppError::new(ErrorCode::ExecutionError, "process stdin is closed")
                })?;
                stdin.write_all(bytes).await.map_err(process_io)?;
                stdin.flush().await.map_err(process_io)
            }
            None => Err(AppError::new(
                ErrorCode::ExecutionError,
                "process stdin is closed",
            )),
        }
    }

    pub async fn read_stdout_line(
        &mut self,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>, AppError> {
        let read_result = match self.inner.as_mut() {
            Some(ProcessInner::Real(real)) => match real.stdout.as_mut() {
                Some(reader) => read_bounded_line(reader, max_bytes).await,
                None => Ok(None),
            },
            Some(ProcessInner::Scripted(scripted)) => match scripted.stdout.as_mut() {
                Some(reader) => read_bounded_line(reader, max_bytes).await,
                None => Ok(None),
            },
            None => Ok(None),
        }?;
        if let Some(line) = &read_result {
            self.record_stdout(line);
        }
        Ok(read_result)
    }

    pub async fn read_stderr_line(
        &mut self,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>, AppError> {
        let read_result = match self.inner.as_mut() {
            Some(ProcessInner::Real(real)) => match real.stderr.as_mut() {
                Some(reader) => read_bounded_line(reader, max_bytes).await,
                None => Ok(None),
            },
            Some(ProcessInner::Scripted(scripted)) => match scripted.stderr.as_mut() {
                Some(reader) => read_bounded_line(reader, max_bytes).await,
                None => Ok(None),
            },
            None => Ok(None),
        }?;
        if let Some(line) = &read_result {
            self.record_stderr(line);
        }
        Ok(read_result)
    }

    pub async fn wait(&mut self, requested_deadline: Instant) -> Result<ProcessOutput, AppError> {
        let effective_deadline = self.deadline.min(requested_deadline);
        if self.inner.is_none() {
            return Ok(self.output_snapshot());
        }
        let inner = self.inner.take().expect("inner checked above");
        match inner {
            ProcessInner::Real(mut real) => {
                let existing_stdout = std::mem::take(&mut self.stdout_buf);
                let existing_stderr = std::mem::take(&mut self.stderr_buf);
                let max_stdout = self.max_stdout;
                let max_stderr = self.max_stderr;
                let stdout_task =
                    tokio::spawn(pump_output(real.stdout.take(), existing_stdout, max_stdout));
                let stderr_task =
                    tokio::spawn(pump_output(real.stderr.take(), existing_stderr, max_stderr));

                let outcome = tokio::select! {
                    biased;
                    _ = self.cancel.cancelled() => Err(ProcessFailure::Cancelled),
                    _ = tokio::time::sleep_until(tokio::time::Instant::from_std(effective_deadline)) => Err(ProcessFailure::TimedOut),
                    result = real.child.wait() => {
                        result.map_err(|error| ProcessFailure::Io(error.to_string()))
                    }
                };

                match outcome {
                    Ok(status) => {
                        self.exit_status = status.code();
                        real.process_tree.kill_remaining();
                        real.process_tree.mark_reaped();
                        let drain_deadline =
                            effective_deadline.max(Instant::now() + Duration::from_millis(250));
                        let drained = tokio::time::timeout_at(
                            tokio::time::Instant::from_std(drain_deadline),
                            async { tokio::join!(stdout_task, stderr_task) },
                        )
                        .await;
                        if let Ok((out_result, err_result)) = drained {
                            let (out_buf, out_truncated) = join_pump(out_result)?;
                            let (err_buf, err_truncated) = join_pump(err_result)?;
                            self.stdout_buf = out_buf;
                            self.stderr_buf = err_buf;
                            self.stdout_truncated |= out_truncated;
                            self.stderr_truncated |= err_truncated;
                        } else {
                            self.stdout_truncated = true;
                        }
                        Ok(self.output_snapshot())
                    }
                    Err(failure) => {
                        let grace = Duration::from_millis(500);
                        terminate_and_reap_real(&mut real.child, &mut real.process_tree, grace)
                            .await;
                        stdout_task.abort();
                        stderr_task.abort();
                        Err(failure.into_app_error())
                    }
                }
            }
            ProcessInner::Scripted(mut scripted) => {
                let existing_stdout = std::mem::take(&mut self.stdout_buf);
                let existing_stderr = std::mem::take(&mut self.stderr_buf);
                let max_stdout = self.max_stdout;
                let max_stderr = self.max_stderr;
                let stdout_task = tokio::spawn(pump_output(
                    scripted.stdout.take(),
                    existing_stdout,
                    max_stdout,
                ));
                let stderr_task = tokio::spawn(pump_output(
                    scripted.stderr.take(),
                    existing_stderr,
                    max_stderr,
                ));
                let outcome = tokio::select! {
                    biased;
                    _ = self.cancel.cancelled() => Err(ProcessFailure::Cancelled),
                    _ = tokio::time::sleep_until(tokio::time::Instant::from_std(effective_deadline)) => Err(ProcessFailure::TimedOut),
                    _ = sleep(scripted.exit_delay) => Ok(scripted.exit_status),
                };
                match outcome {
                    Ok(code) => {
                        self.exit_status = Some(code);
                        let drained = tokio::time::timeout_at(
                            tokio::time::Instant::from_std(
                                effective_deadline.max(Instant::now() + Duration::from_millis(250)),
                            ),
                            async { tokio::join!(stdout_task, stderr_task) },
                        )
                        .await;
                        for task in &scripted.tasks {
                            task.abort();
                        }
                        set_scripted_record(&scripted.record, |record| record.reaped = true);
                        if let Ok((out_result, err_result)) = drained {
                            let (out_buf, out_truncated) = join_pump(out_result)?;
                            let (err_buf, err_truncated) = join_pump(err_result)?;
                            self.stdout_buf = out_buf;
                            self.stderr_buf = err_buf;
                            self.stdout_truncated |= out_truncated;
                            self.stderr_truncated |= err_truncated;
                        } else {
                            self.stdout_truncated = true;
                        }
                        Ok(self.output_snapshot())
                    }
                    Err(failure) => {
                        for task in &scripted.tasks {
                            task.abort();
                        }
                        stdout_task.abort();
                        stderr_task.abort();
                        set_scripted_record(&scripted.record, |record| {
                            record.cancelled = true;
                            record.reaped = true;
                        });
                        Err(failure.into_app_error())
                    }
                }
            }
        }
    }

    pub async fn cancel_and_reap(&mut self, grace: Duration) -> Result<(), AppError> {
        self.cancel.cancel();
        let Some(inner) = self.inner.take() else {
            return Ok(());
        };
        match inner {
            ProcessInner::Real(mut real) => {
                let status =
                    terminate_and_reap_real(&mut real.child, &mut real.process_tree, grace).await;
                self.exit_status = status;
                Ok(())
            }
            ProcessInner::Scripted(scripted) => {
                for task in &scripted.tasks {
                    task.abort();
                }
                set_scripted_record(&scripted.record, |record| {
                    record.cancelled = true;
                    record.reaped = true;
                });
                Ok(())
            }
        }
    }

    fn record_stdout(&mut self, bytes: &[u8]) {
        append_capped(
            &mut self.stdout_buf,
            bytes,
            self.max_stdout,
            &mut self.stdout_truncated,
        );
    }

    fn record_stderr(&mut self, bytes: &[u8]) {
        append_capped(
            &mut self.stderr_buf,
            bytes,
            self.max_stderr,
            &mut self.stderr_truncated,
        );
    }

    fn output_snapshot(&self) -> ProcessOutput {
        ProcessOutput {
            status: self.exit_status,
            stdout: self.stdout_buf.clone(),
            stderr: self.stderr_buf.clone(),
            duration: self.started.elapsed(),
            truncated: self.stdout_truncated || self.stderr_truncated,
        }
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        match self.inner.take() {
            Some(ProcessInner::Real(mut real)) => {
                real.process_tree.kill_now();
                let _ = real.child.start_kill();
                real.process_tree.mark_reaped();
            }
            Some(ProcessInner::Scripted(scripted)) => {
                for task in &scripted.tasks {
                    task.abort();
                }
                set_scripted_record(&scripted.record, |record| record.reaped = true);
            }
            None => {}
        }
    }
}

enum ProcessFailure {
    Cancelled,
    TimedOut,
    Io(String),
}

impl ProcessFailure {
    fn into_app_error(self) -> AppError {
        match self {
            Self::Cancelled => AppError::new(ErrorCode::ExecutionError, "process cancelled"),
            Self::TimedOut => AppError::new(ErrorCode::ExecutionError, "process timed out"),
            Self::Io(message) => AppError::new(
                ErrorCode::ExecutionError,
                format!("process failed: {message}"),
            ),
        }
    }
}

async fn terminate_and_reap_real(
    child: &mut Child,
    process_tree: &mut ProcessTreeGuard,
    grace: Duration,
) -> Option<i32> {
    process_tree.send_terminate();
    let status = match tokio::time::timeout(grace, child.wait()).await {
        Ok(Ok(status)) => Some(status),
        Ok(Err(_)) => None,
        Err(_) => {
            process_tree.kill_now();
            child.wait().await.ok()
        }
    };
    process_tree.kill_now();
    process_tree.mark_reaped();
    status.and_then(|status| status.code())
}

async fn pump_output<R>(
    reader: Option<BufReader<R>>,
    initial: Vec<u8>,
    cap: usize,
) -> (Vec<u8>, bool)
where
    R: AsyncRead + Unpin,
{
    let mut buffer = initial;
    let mut truncated = buffer.len() > cap;
    if buffer.len() > cap {
        buffer.truncate(cap);
    }
    let Some(mut reader) = reader else {
        return (buffer, truncated);
    };
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        let read = match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => break,
        };
        if append_capped(&mut buffer, &chunk[..read], cap, &mut truncated) {
            // Continue draining so the child cannot block on a full pipe.
        }
    }
    (buffer, truncated)
}

fn append_capped(buffer: &mut Vec<u8>, bytes: &[u8], cap: usize, truncated: &mut bool) -> bool {
    let remaining = cap.saturating_sub(buffer.len());
    let keep = remaining.min(bytes.len());
    buffer.extend_from_slice(&bytes[..keep]);
    if keep < bytes.len() {
        *truncated = true;
    }
    *truncated
}

fn join_pump(
    result: Result<(Vec<u8>, bool), tokio::task::JoinError>,
) -> Result<(Vec<u8>, bool), AppError> {
    result.map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("output reader task failed: {error}"),
        )
    })
}

async fn read_bounded_line<R>(reader: &mut R, max_bytes: usize) -> Result<Option<Vec<u8>>, AppError>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await.map_err(process_io)?.to_vec();
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Ok(Some(line))
            };
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map_or(available.len(), |position| position + 1);
        if line.len().saturating_add(take) > max_bytes {
            drain_oversized_line(reader, newline.is_some()).await?;
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("process output line exceeds {max_bytes} bytes"),
            ));
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            return Ok(Some(line));
        }
    }
}

async fn drain_oversized_line<R>(
    reader: &mut R,
    already_found_newline: bool,
) -> Result<(), AppError>
where
    R: AsyncBufRead + Unpin,
{
    if already_found_newline {
        let available = reader.fill_buf().await.map_err(process_io)?;
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            reader.consume(position + 1);
        }
        return Ok(());
    }
    loop {
        let available = reader.fill_buf().await.map_err(process_io)?;
        if available.is_empty() {
            return Ok(());
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            reader.consume(position + 1);
            return Ok(());
        }
        let len = available.len();
        reader.consume(len);
    }
}

fn process_io(error: std::io::Error) -> AppError {
    AppError::new(
        ErrorCode::ExecutionError,
        format!("process I/O failed: {error}"),
    )
}

struct ProcessTreeGuard {
    #[cfg(unix)]
    pgid: i32,
    #[cfg(windows)]
    job: WindowsJob,
    #[cfg(not(any(unix, windows)))]
    _private: (),
    reaped: bool,
}

#[cfg(unix)]
impl ProcessTreeGuard {
    fn attach(pid: u32, _child: &Child) -> Result<Self, AppError> {
        let pgid = i32::try_from(pid)
            .map_err(|_| AppError::new(ErrorCode::ExecutionError, "process id overflow"))?;
        Ok(Self {
            pgid,
            reaped: false,
        })
    }

    fn send_terminate(&mut self) {
        if self.reaped {
            return;
        }
        use nix::sys::signal::{kill, Signal};
        use nix::unistd::Pid;
        let _ = kill(Pid::from_raw(-self.pgid), Signal::SIGTERM);
    }

    fn kill_now(&self) {
        if self.reaped {
            return;
        }
        use nix::sys::signal::{kill, Signal};
        use nix::unistd::Pid;
        let _ = kill(Pid::from_raw(-self.pgid), Signal::SIGKILL);
    }

    fn kill_remaining(&self) {
        self.kill_now();
    }

    fn mark_reaped(&mut self) {
        self.reaped = true;
    }
}

#[cfg(unix)]
impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        self.kill_now();
    }
}

#[cfg(windows)]
struct WindowsJob {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for WindowsJob {}

#[cfg(windows)]
unsafe impl Sync for WindowsJob {}

#[cfg(windows)]
impl WindowsJob {
    fn create_for_pid(pid: u32) -> Result<Self, AppError> {
        use std::ffi::c_void;
        use std::mem::{size_of, zeroed};
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };

        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() || job == INVALID_HANDLE_VALUE {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "CreateJobObjectW failed: {}",
                    std::io::Error::last_os_error()
                ),
            ));
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            let error = std::io::Error::last_os_error();
            unsafe {
                CloseHandle(job);
            }
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("SetInformationJobObject failed: {error}"),
            ));
        }
        let process = unsafe {
            OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if process.is_null() {
            let error = std::io::Error::last_os_error();
            unsafe {
                CloseHandle(job);
            }
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("OpenProcess failed: {error}"),
            ));
        }
        let assigned = unsafe { AssignProcessToJobObject(job, process) };
        let assignment_error = if assigned == 0 {
            Some(std::io::Error::last_os_error())
        } else {
            None
        };
        unsafe {
            CloseHandle(process);
        }
        if let Some(error) = assignment_error {
            unsafe {
                CloseHandle(job);
            }
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("AssignProcessToJobObject failed: {error}"),
            ));
        }
        Ok(Self { handle: job })
    }

    fn terminate(&self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            TerminateJobObject(self.handle, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsJob {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(windows)]
impl ProcessTreeGuard {
    fn attach(pid: u32, _child: &Child) -> Result<Self, AppError> {
        Ok(Self {
            job: WindowsJob::create_for_pid(pid)?,
            reaped: false,
        })
    }

    fn send_terminate(&mut self) {
        if !self.reaped {
            self.job.terminate();
        }
    }

    fn kill_now(&self) {
        if !self.reaped {
            self.job.terminate();
        }
    }

    fn kill_remaining(&self) {
        self.kill_now();
    }

    fn mark_reaped(&mut self) {
        self.reaped = true;
    }
}

#[cfg(not(any(unix, windows)))]
impl ProcessTreeGuard {
    fn attach(_pid: u32, _child: &Child) -> Result<Self, AppError> {
        Ok(Self {
            _private: (),
            reaped: false,
        })
    }

    fn send_terminate(&mut self) {}
    fn kill_now(&self) {}
    fn kill_remaining(&self) {}
    fn mark_reaped(&mut self) {
        self.reaped = true;
    }
}

pub fn resolve_executable(
    program: &str,
    env: &EnvPolicy,
    cwd: Option<&Path>,
    fallback_dirs: &[PathBuf],
) -> Result<PathBuf, AppError> {
    if program.is_empty() || program.contains('\0') {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "program must be non-empty",
        ));
    }
    if program.contains('/') || program.contains('\\') || Path::new(program).is_absolute() {
        let candidate = if Path::new(program).is_absolute() {
            PathBuf::from(program)
        } else {
            cwd.unwrap_or_else(|| Path::new(".")).join(program)
        };
        let pathext = env.value("PATHEXT");
        return resolve_explicit_candidate(&candidate, program, pathext.as_deref());
    }

    let mut dirs = Vec::new();
    let pathext = env.value("PATHEXT");
    if let Some(path_value) = env.path_value() {
        dirs.extend(std::env::split_paths(&OsString::from(path_value)));
    }
    dirs.extend(fallback_dirs.iter().cloned());
    dirs.extend(default_search_dirs(env));
    let mut seen = BTreeSet::new();
    for dir in dirs {
        let key = dir.to_string_lossy().into_owned();
        if !seen.insert(key) {
            continue;
        }
        if let Some(found) = find_in_dir(&dir, program, pathext.as_deref()) {
            return Ok(found);
        }
    }
    Err(AppError::new(
        ErrorCode::ExecutionError,
        format!("executable not found: {program}"),
    ))
}

fn resolve_explicit_candidate(
    candidate: &Path,
    program: &str,
    pathext: Option<&str>,
) -> Result<PathBuf, AppError> {
    if let Some(found) = candidate_variants(candidate, pathext)
        .into_iter()
        .find(|path| is_executable(path))
    {
        return Ok(found);
    }
    Err(AppError::new(
        ErrorCode::ExecutionError,
        format!("executable not found: {program}"),
    ))
}

fn find_in_dir(dir: &Path, program: &str, pathext: Option<&str>) -> Option<PathBuf> {
    candidate_variants(&dir.join(program), pathext)
        .into_iter()
        .find(|path| is_executable(path))
}

fn candidate_variants(base: &Path, pathext: Option<&str>) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let prefers_cmd = base.extension().is_none()
            && base
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| matches!(stem.to_ascii_lowercase().as_str(), "npx" | "pnpm"));
        let mut variants = Vec::new();
        if prefers_cmd {
            variants.push(base.with_extension("cmd"));
        }
        variants.push(base.to_path_buf());
        let ext = base
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase());
        if !matches!(ext.as_deref(), Some("exe" | "cmd" | "bat" | "com" | "ps1")) {
            let pathext = pathext.unwrap_or(".COM;.EXE;.BAT;.CMD");
            for suffix in pathext.split(';').filter(|value| !value.is_empty()) {
                let candidate = OsString::from(base.as_os_str());
                let mut candidate = candidate;
                candidate.push(suffix.to_ascii_lowercase());
                variants.push(PathBuf::from(candidate));
            }
        }
        variants
    }
    #[cfg(not(windows))]
    {
        let _ = pathext;
        vec![base.to_path_buf()]
    }
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn default_search_dirs(env: &EnvPolicy) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(unix)]
    {
        dirs.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
                .into_iter()
                .map(PathBuf::from),
        );
        if let Some(home) = env
            .set
            .get("HOME")
            .cloned()
            .or_else(|| std::env::var("HOME").ok())
        {
            dirs.push(PathBuf::from(&home).join(".local/bin"));
            dirs.push(PathBuf::from(&home).join(".cargo/bin"));
            dirs.push(PathBuf::from(&home).join(".local/share/pnpm"));
        }
    }
    #[cfg(windows)]
    {
        let local_app_data = env.value("LOCALAPPDATA");
        let program_files = env.value("PROGRAMFILES");
        let program_files_x86 = env.value("PROGRAMFILES(X86)");
        let app_data = env.value("APPDATA");
        let system_root = env.value("SYSTEMROOT");
        let user_profile = env.value("USERPROFILE");
        if let Some(root) = program_files {
            dirs.push(PathBuf::from(&root).join("nodejs"));
            dirs.push(PathBuf::from(&root).join("Git").join("cmd"));
            dirs.push(PathBuf::from(&root).join("Git").join("bin"));
        }
        if let Some(root) = program_files_x86 {
            dirs.push(PathBuf::from(&root).join("nodejs"));
            dirs.push(PathBuf::from(&root).join("Git").join("cmd"));
            dirs.push(PathBuf::from(&root).join("Git").join("bin"));
        }
        if let Some(root) = local_app_data {
            dirs.push(PathBuf::from(&root).join("Programs").join("nodejs"));
            dirs.push(PathBuf::from(&root).join("pnpm"));
            dirs.push(PathBuf::from(&root).join("Microsoft").join("WindowsApps"));
        }
        if let Some(root) = app_data {
            dirs.push(PathBuf::from(root).join("npm"));
        }
        if let Some(root) = system_root {
            dirs.push(PathBuf::from(&root).join("System32"));
            dirs.push(
                PathBuf::from(&root)
                    .join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0"),
            );
        }
        if let Some(root) = user_profile {
            dirs.push(PathBuf::from(&root).join(".cargo").join("bin"));
        }
    }
    dirs
}

fn augment_tool_path(resolved: &Path, requested_program: &str, env: &mut BTreeMap<String, String>) {
    let stem = Path::new(requested_program)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(requested_program)
        .to_ascii_lowercase();
    if !matches!(stem.as_str(), "npx" | "pnpm") {
        return;
    }
    let Some(parent) = resolved.parent() else {
        return;
    };
    let path_key = env
        .keys()
        .find(|key| env_keys_equal(key, "PATH"))
        .cloned()
        .unwrap_or_else(|| "PATH".to_string());
    let mut entries = vec![parent.to_path_buf()];
    if let Some(existing) = env.get(&path_key) {
        entries.extend(std::env::split_paths(&OsString::from(existing)));
    }
    let joined =
        std::env::join_paths(entries).unwrap_or_else(|_| OsString::from(parent.as_os_str()));
    env.insert(path_key, joined.to_string_lossy().into_owned());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequiredTool {
    Git,
    Pnpm,
}

impl RequiredTool {
    pub fn program(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Pnpm => "pnpm",
        }
    }

    pub fn minimum_version(self) -> (u64, u64, u64) {
        match self {
            Self::Git => GIT_MIN_VERSION,
            Self::Pnpm => PNPM_MIN_VERSION,
        }
    }
}

pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        let mut cursor = index;
        let mut numbers = Vec::new();
        loop {
            let number_start = cursor;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            if cursor == number_start {
                break;
            }
            let number = text[number_start..cursor].parse::<u64>().ok()?;
            numbers.push(number);
            if numbers.len() < 3 && cursor < bytes.len() && bytes[cursor] == b'.' {
                cursor += 1;
            } else {
                break;
            }
        }
        if numbers.len() == 3 {
            return Some((numbers[0], numbers[1], numbers[2]));
        }
        index = start + 1;
    }
    None
}

pub fn validate_minimum_version(
    tool: RequiredTool,
    output: &str,
) -> Result<(u64, u64, u64), AppError> {
    let parsed = parse_version(output).ok_or_else(|| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot parse {} version", tool.program()),
        )
    })?;
    let minimum = tool.minimum_version();
    if parsed < minimum {
        return Err(AppError::new(
            ErrorCode::ExecutionError,
            format!(
                "{} {}.{}.{} is below the minimum supported version {}.{}.{}",
                tool.program(),
                parsed.0,
                parsed.1,
                parsed.2,
                minimum.0,
                minimum.1,
                minimum.2
            ),
        ));
    }
    Ok(parsed)
}

pub async fn check_tool_version(
    runner: &dyn ProcessRunner,
    tool: RequiredTool,
    cancel: CancellationToken,
) -> Result<(u64, u64, u64), AppError> {
    let spec = ProcessSpec {
        args: vec!["--version".to_string()],
        timeout: Duration::from_secs(10),
        ..ProcessSpec::new(tool.program())
    };
    let output = runner.run(spec, cancel).await?;
    if output.status != Some(0) {
        return Err(AppError::new(
            ErrorCode::ExecutionError,
            format!("{} --version failed", tool.program()),
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    validate_minimum_version(tool, &text)
}

pub fn build_npx_skills_args(args: &[String]) -> Result<Vec<String>, AppError> {
    let mut built = vec!["-y".to_string(), SKILLS_PACKAGE_SPEC.to_string()];
    for arg in args {
        if arg.contains('\0') {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "npx skills argument contains NUL",
            ));
        }
    }
    built.extend(args.iter().cloned());
    Ok(built)
}

/// Validate a fallback install command parsed from tool output.
///
/// Only `add`, one canonical GitHub repository URL and a small allowlist of
/// non-mutating flags are accepted. Any `remove`, `update`, `check`, shell
/// metacharacter or extra option is rejected.
pub fn validate_npx_skills_fallback(args: &[String]) -> Result<(), AppError> {
    if args.len() < 2 || args[0] != "add" {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "only npx skills add fallback commands are allowed",
        ));
    }
    if !is_canonical_github_url(&args[1])? {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "fallback source must be a canonical GitHub repository URL",
        ));
    }
    for option in &args[2..] {
        if !matches!(
            option.as_str(),
            "-g" | "--global" | "-y" | "--yes" | "-l" | "--list"
        ) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!("unsupported npx skills fallback option: {option}"),
            ));
        }
    }
    Ok(())
}

fn is_canonical_github_url(value: &str) -> Result<bool, AppError> {
    if value.contains('\0')
        || value.contains(' ')
        || value
            .chars()
            .any(|ch| matches!(ch, ';' | '|' | '&' | '`' | '$' | '<' | '>'))
    {
        return Ok(false);
    }
    let parsed = Url::parse(value).map_err(|_| {
        AppError::new(
            ErrorCode::BlockedPolicy,
            "fallback source is not a valid URL",
        )
    })?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("github.com")
        || !parsed.username().is_empty()
        || parsed
            .as_str()
            .split_once("://")
            .and_then(|(_, rest)| rest.split('/').next())
            .is_some_and(|authority| authority.contains('@'))
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Ok(false);
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|segments| segments.filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();
    if segments.len() != 2 {
        return Ok(false);
    }
    let owner_ok = segments[0]
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
    let repo = segments[1].strip_suffix(".git").unwrap_or(segments[1]);
    let repo_ok = !repo.is_empty()
        && repo
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
    Ok(owner_ok && repo_ok)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnpmAction {
    Add,
    Remove,
    Install,
}

pub fn build_pnpm_args(action: PnpmAction, package: Option<&str>) -> Result<Vec<String>, AppError> {
    match action {
        PnpmAction::Install => {
            if package.is_some() {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "pnpm install does not accept a package name",
                ));
            }
            Ok(vec!["install".to_string(), "--ignore-scripts".to_string()])
        }
        PnpmAction::Add | PnpmAction::Remove => {
            let package = package.ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    "pnpm add/remove requires a package name",
                )
            })?;
            validate_npm_package_spec(package)?;
            let verb = if action == PnpmAction::Add {
                "add"
            } else {
                "remove"
            };
            Ok(vec![
                verb.to_string(),
                "--ignore-scripts".to_string(),
                "--".to_string(),
                package.to_string(),
            ])
        }
    }
}

pub fn validate_npm_package_spec(package: &str) -> Result<(), AppError> {
    if package.is_empty()
        || package.len() > 214
        || package.starts_with('-')
        || package.contains('\0')
        || package.chars().any(|ch| {
            ch.is_whitespace()
                || ch.is_control()
                || matches!(
                    ch,
                    ';' | '&'
                        | '|'
                        | '`'
                        | '$'
                        | '<'
                        | '>'
                        | '\\'
                        | '"'
                        | '\''
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | ':'
                )
        })
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "package name contains forbidden characters",
        ));
    }
    let (name_part, version_part) = split_package_version(package);
    let name = if let Some(scoped) = name_part.strip_prefix('@') {
        let Some((scope, name)) = scoped.split_once('/') else {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "scoped package must contain exactly one slash",
            ));
        };
        if scope.is_empty() || !valid_npm_name_part(scope) {
            return Err(AppError::new(ErrorCode::BlockedPolicy, "invalid npm scope"));
        }
        if name.is_empty() || !valid_npm_name_part(name) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "invalid npm package name",
            ));
        }
        name
    } else {
        if name_part.contains('/') || !valid_npm_name_part(name_part) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "invalid npm package name",
            ));
        }
        name_part
    };
    if name == "." || name == ".." {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "invalid npm package name",
        ));
    }
    if let Some(version) = version_part {
        if version.is_empty()
            || !version
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '+'))
        {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "invalid npm package version",
            ));
        }
    }
    Ok(())
}

fn split_package_version(package: &str) -> (&str, Option<&str>) {
    let search_start = if package.starts_with('@') {
        package.find('/').map_or(1, |slash| slash + 1)
    } else {
        0
    };
    match package[search_start..].find('@') {
        Some(offset) => {
            let index = search_start + offset;
            (&package[..index], Some(&package[index + 1..]))
        }
        None => (package, None),
    }
}

fn valid_npm_name_part(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('.')
        && !value.ends_with('.')
        && value.chars().all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-')
        })
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ScriptedProcessSpec {
    pub stdout_chunks: Vec<Vec<u8>>,
    pub stderr_chunks: Vec<Vec<u8>>,
    pub chunk_delay: Duration,
    pub exit_delay: Duration,
    pub exit_status: i32,
}

impl Default for ScriptedProcessSpec {
    fn default() -> Self {
        Self {
            stdout_chunks: Vec::new(),
            stderr_chunks: Vec::new(),
            chunk_delay: Duration::ZERO,
            exit_delay: Duration::ZERO,
            exit_status: 0,
        }
    }
}

#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptedProcessRecord {
    pub stdin: Vec<u8>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub cancelled: bool,
    pub reaped: bool,
}

#[doc(hidden)]
pub fn scripted_process(
    spec: ScriptedProcessSpec,
    cancel: CancellationToken,
) -> (ProcessHandle, Arc<Mutex<ScriptedProcessRecord>>) {
    let record = Arc::new(Mutex::new(ScriptedProcessRecord::default()));
    let (stdout_reader, mut stdout_writer) = tokio::io::duplex(64 * 1024);
    let (stderr_reader, mut stderr_writer) = tokio::io::duplex(64 * 1024);
    let (stdin_writer, mut stdin_reader) = tokio::io::duplex(64 * 1024);
    let mut tasks = Vec::new();

    let stdout_record = record.clone();
    let stdout_chunks = spec.stdout_chunks.clone();
    let chunk_delay = spec.chunk_delay;
    tasks.push(tokio::spawn(async move {
        for chunk in stdout_chunks {
            if !chunk_delay.is_zero() {
                sleep(chunk_delay).await;
            }
            if stdout_writer.write_all(&chunk).await.is_err() {
                break;
            }
            let _ = stdout_writer.flush().await;
            set_scripted_record(&stdout_record, |record| {
                record.stdout.extend_from_slice(&chunk);
            });
        }
    }));

    let stderr_record = record.clone();
    let stderr_chunks = spec.stderr_chunks.clone();
    tasks.push(tokio::spawn(async move {
        for chunk in stderr_chunks {
            if !chunk_delay.is_zero() {
                sleep(chunk_delay).await;
            }
            if stderr_writer.write_all(&chunk).await.is_err() {
                break;
            }
            let _ = stderr_writer.flush().await;
            set_scripted_record(&stderr_record, |record| {
                record.stderr.extend_from_slice(&chunk);
            });
        }
    }));

    let stdin_record = record.clone();
    tasks.push(tokio::spawn(async move {
        let mut buffer = [0_u8; 4096];
        loop {
            match stdin_reader.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    set_scripted_record(&stdin_record, |record| {
                        record.stdin.extend_from_slice(&buffer[..read]);
                    });
                }
            }
        }
    }));

    let handle = ProcessHandle {
        inner: Some(ProcessInner::Scripted(ScriptedProcess {
            stdin: Some(stdin_writer),
            stdout: Some(BufReader::new(stdout_reader)),
            stderr: Some(BufReader::new(stderr_reader)),
            tasks,
            record: record.clone(),
            exit_delay: spec.exit_delay,
            exit_status: spec.exit_status,
        })),
        cancel,
        deadline: Instant::now() + Duration::from_secs(60),
        started: Instant::now(),
        stdout_buf: Vec::new(),
        stderr_buf: Vec::new(),
        stdout_truncated: false,
        stderr_truncated: false,
        max_stdout: DEFAULT_MAX_STDOUT,
        max_stderr: DEFAULT_MAX_STDERR,
        exit_status: None,
        _kill_on_drop: true,
        _program: PathBuf::from("scripted"),
    };
    (handle, record)
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn windows_prefers_cmd_shim_and_preserves_sibling_node_path() {
        let temp = crate::test_env::scoped_tempdir().unwrap();
        let bin = temp.path().join("nodejs");
        std::fs::create_dir_all(&bin).unwrap();
        let shim = bin.join("npx.cmd");
        std::fs::write(&shim, b"@echo off\r\n").unwrap();
        std::fs::write(bin.join("node.exe"), b"placeholder").unwrap();
        let env = EnvPolicy::clean().with_var("PATH", bin.to_string_lossy().into_owned());
        let resolved = resolve_executable("npx", &env, None, &[]).unwrap();
        assert_eq!(
            resolved.file_name().and_then(|name| name.to_str()),
            Some("npx.cmd")
        );
        let mut child_env = BTreeMap::new();
        child_env.insert("PATH".to_string(), r"C:\Windows\System32".to_string());
        augment_tool_path(&resolved, "npx", &mut child_env);
        let entries: Vec<PathBuf> =
            std::env::split_paths(&OsString::from(child_env.get("PATH").unwrap())).collect();
        assert_eq!(entries.first(), Some(&bin));
    }

    #[test]
    fn windows_uses_pathext_from_child_environment_policy() {
        let temp = crate::test_env::scoped_tempdir().unwrap();
        let bin = temp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let executable = bin.join("custom-tool.custom");
        std::fs::write(&executable, b"placeholder").unwrap();
        let env = EnvPolicy::clean()
            .with_var("PATH", bin.to_string_lossy().into_owned())
            .with_var("PATHEXT", ".CUSTOM");
        let resolved = resolve_executable("custom-tool", &env, None, &[]).unwrap();
        assert_eq!(resolved, executable);
    }

    #[test]
    fn windows_finds_git_from_program_files_fallback() {
        let temp = crate::test_env::scoped_tempdir().unwrap();
        let program_files = temp.path().join("ProgramFiles");
        let bin = program_files.join("Git").join("cmd");
        std::fs::create_dir_all(&bin).unwrap();
        let executable = bin.join("git.exe");
        std::fs::write(&executable, b"placeholder").unwrap();
        let env = EnvPolicy::clean()
            .with_var("PROGRAMFILES", program_files.to_string_lossy().into_owned());
        let resolved = resolve_executable("git", &env, None, &[]).unwrap();
        assert_eq!(resolved, executable);
    }

    #[tokio::test]
    async fn windows_child_processes_do_not_create_console_windows() {
        let script = r#"Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ConsoleProbe {
  [DllImport("kernel32.dll")] public static extern IntPtr GetConsoleWindow();
}
'@; [Console]::WriteLine([ConsoleProbe]::GetConsoleWindow() -ne [IntPtr]::Zero)"#;
        let mut spec = ProcessSpec::new("powershell.exe");
        spec.args = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
            script.to_string(),
        ];
        let output = SystemProcessRunner::new()
            .run(spec, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(output.status, Some(0));
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.trim().eq_ignore_ascii_case("False"),
            "unexpected console probe output: {stdout:?}"
        );
    }
}

fn set_scripted_record<F>(record: &Arc<Mutex<ScriptedProcessRecord>>, update: F)
where
    F: FnOnce(&mut ScriptedProcessRecord),
{
    let mut guard = record
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    update(&mut guard);
}
