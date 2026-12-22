//! Packaged App cold-start smoke test with an empty temporary HOME.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use crate::util;

const APP_BINARY_RELATIVE: &str = "Contents/MacOS/skill-mcp-studio";
const PROCESS_NAME: &str = "skill-mcp-studio";

#[derive(Debug, Clone, PartialEq)]
pub struct ColdStartOptions {
    pub app: PathBuf,
    pub timeout_secs: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColdStartStatus {
    Passed,
    Failed,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColdStartReport {
    pub status: ColdStartStatus,
    pub detail: String,
    pub footer: Option<String>,
}

pub trait ColdStartHost {
    fn preflight(&self, app: &Path) -> Result<(), String>;
    fn running_pids(&self, app: &Path) -> Result<Vec<u32>, String>;
    fn quit(&self, pids: &[u32]) -> Result<(), String>;
    fn spawn(&self, binary: &Path, home: &Path, log: &Path) -> Result<(), String>;
    fn activate(&self) -> Result<(), String>;
    fn read_text(&self) -> Result<String, String>;
    fn terminate(&self, app: &Path) -> Result<(), String>;
}

fn usage() -> String {
    "用法: cargo xtask cold-start --app <path> --timeout <sec>".to_string()
}

pub fn parse_args(args: &[String]) -> Result<Option<ColdStartOptions>, String> {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return Ok(None);
    }
    let mut app: Option<PathBuf> = None;
    let mut timeout: Option<f64> = None;
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--help" || arg == "-h" {
            return Err(usage());
        }
        let value = if arg == "--app" || arg == "--timeout" {
            let value = args
                .get(index + 1)
                .ok_or_else(|| format!("{arg} 需要参数"))?;
            index += 2;
            value.as_str()
        } else if let Some(value) = arg.strip_prefix("--app=") {
            index += 1;
            value
        } else if let Some(value) = arg.strip_prefix("--timeout=") {
            index += 1;
            value
        } else {
            return Err(format!("cold-start 未知参数：{arg}\n{}", usage()));
        };
        if arg == "--app" || arg.starts_with("--app=") {
            if app.is_some() {
                return Err("--app 只能出现一次".to_string());
            }
            if value.trim().is_empty() {
                return Err("--app 需要非空路径".to_string());
            }
            app = Some(PathBuf::from(value));
        } else {
            if timeout.is_some() {
                return Err("--timeout 只能出现一次".to_string());
            }
            let parsed = value
                .parse::<f64>()
                .map_err(|_| format!("非法 --timeout 值：{value:?}"))?;
            if !parsed.is_finite() || parsed <= 0.0 {
                return Err(format!("--timeout 必须为大于 0 的有限秒数，收到 {value:?}"));
            }
            timeout = Some(parsed);
        }
    }
    let app = app.ok_or_else(|| format!("缺少 --app\n{}", usage()))?;
    let timeout_secs = timeout.ok_or_else(|| format!("缺少 --timeout\n{}", usage()))?;
    Ok(Some(ColdStartOptions { app, timeout_secs }))
}

fn is_version_footer(line: &str) -> bool {
    let line = line.trim();
    let Some(rest) = line.strip_prefix('v') else {
        return false;
    };
    let Some((version, build_part)) = rest.split_once(" (build ") else {
        return false;
    };
    let Some(build) = build_part.strip_suffix(')') else {
        return false;
    };
    let version_parts: Vec<&str> = version.split('.').collect();
    version_parts.len() == 3
        && version_parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && !build.is_empty()
        && build.bytes().all(|byte| byte.is_ascii_digit())
}

fn find_footer(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| is_version_footer(line))
        .map(str::to_string)
}

fn error_markers(text: &str) -> Vec<&'static str> {
    const MARKERS: &[&str] = &[
        "not allowed by ACL",
        "Origin header is not a valid URL",
        "Plugin not found",
        "Traceback",
        "is not defined",
        "操作失败",
    ];
    MARKERS
        .iter()
        .copied()
        .filter(|marker| text.lines().any(|line| line.contains(marker)))
        .collect()
}

pub fn execute_with<H: ColdStartHost + ?Sized>(
    options: &ColdStartOptions,
    host: &H,
    poll_interval: Duration,
) -> ColdStartReport {
    if !options.timeout_secs.is_finite() || options.timeout_secs <= 0.0 {
        return ColdStartReport {
            status: ColdStartStatus::Failed,
            detail: "timeout 必须为大于 0 的有限秒数".to_string(),
            footer: None,
        };
    }
    let binary = options.app.join(APP_BINARY_RELATIVE);
    if !binary.is_file() {
        return ColdStartReport {
            status: ColdStartStatus::Failed,
            detail: format!("找不到 App 二进制：{}", binary.display()),
            footer: None,
        };
    }
    if let Err(reason) = host.preflight(&options.app) {
        let _ = host.terminate(&options.app);
        return ColdStartReport {
            status: ColdStartStatus::Unsupported,
            detail: reason,
            footer: None,
        };
    }

    let scratch = match util::TempDir::new("cold-start") {
        Ok(scratch) => scratch,
        Err(error) => {
            let _ = host.terminate(&options.app);
            return ColdStartReport {
                status: ColdStartStatus::Failed,
                detail: error,
                footer: None,
            };
        }
    };
    let home = scratch.path().join("home");
    let log = scratch.path().join("app.log");
    if let Err(error) = fs::create_dir_all(&home) {
        let _ = host.terminate(&options.app);
        return ColdStartReport {
            status: ColdStartStatus::Failed,
            detail: format!("无法创建临时 HOME：{error}"),
            footer: None,
        };
    }

    let running = host.running_pids(&options.app).unwrap_or_default();
    if !running.is_empty() {
        if let Err(error) = host.quit(&running) {
            let _ = host.terminate(&options.app);
            return ColdStartReport {
                status: ColdStartStatus::Failed,
                detail: format!("无法退出运行中的 App 实例：{error}"),
                footer: None,
            };
        }
    }
    if let Err(error) = host.spawn(&binary, &home, &log) {
        let _ = host.terminate(&options.app);
        return ColdStartReport {
            status: ColdStartStatus::Failed,
            detail: format!("无法以空 HOME 启动 App：{error}"),
            footer: None,
        };
    }
    let _ = host.activate();

    let deadline = Instant::now() + Duration::from_secs_f64(options.timeout_secs);
    let poll = poll_interval.max(Duration::from_millis(1));
    loop {
        let text = match host.read_text() {
            Ok(text) => text,
            Err(error) => {
                let _ = host.terminate(&options.app);
                return ColdStartReport {
                    status: ColdStartStatus::Failed,
                    detail: format!("无法读取辅助功能树：{error}"),
                    footer: None,
                };
            }
        };
        if let Some(footer) = find_footer(&text) {
            let markers = error_markers(&text);
            let _ = host.terminate(&options.app);
            if !markers.is_empty() {
                return ColdStartReport {
                    status: ColdStartStatus::Failed,
                    detail: format!("界面出现错误文案：{}", markers.join(", ")),
                    footer: Some(footer),
                };
            }
            return ColdStartReport {
                status: ColdStartStatus::Passed,
                detail: format!("页脚版本号已渲染：{footer}"),
                footer: Some(footer),
            };
        }
        let now = Instant::now();
        if now >= deadline {
            let _ = host.terminate(&options.app);
            return ColdStartReport {
                status: ColdStartStatus::Failed,
                detail: "等待页脚版本号超时；页脚仍为静态占位，renderAll 未执行".to_string(),
                footer: None,
            };
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(poll.min(remaining));
    }
}

fn command_output(program: &str, args: &[&str]) -> Result<(bool, String), String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| format!("无法执行 {program}：{error}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !text.is_empty() && !output.stderr.is_empty() {
        text.push('\n');
    }
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok((output.status.success(), text))
}

#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsHost;

impl ColdStartHost for MacOsHost {
    fn preflight(&self, _app: &Path) -> Result<(), String> {
        if !cfg!(target_os = "macos") {
            return Err("冷启动检查仅在 macOS 上可用".to_string());
        }
        let lock_script = "import CoreGraphics; if let d = CGSessionCopyCurrentDictionary() as? [String: Any] { print(d[\"CGSSessionScreenIsLocked\"] ?? \"nil\") } else { print(\"nil\") }";
        let (success, output) = command_output("swift", &["-e", lock_script])?;
        if !success {
            return Err(format!("无法确认屏幕锁定状态：{}", output.trim()));
        }
        let value = output.trim().to_ascii_lowercase();
        if matches!(value.as_str(), "1" | "true" | "yes") {
            return Err("屏幕已锁定：辅助功能树无法代表真实窗口内容".to_string());
        }
        let ax_script = "import ApplicationServices; print(AXIsProcessTrusted() ? \"1\" : \"0\")";
        let (success, output) = command_output("swift", &["-e", ax_script])?;
        if !success || output.trim() != "1" {
            return Err("缺少辅助功能权限：请在系统设置中给当前终端授权后重试".to_string());
        }
        Ok(())
    }

    fn running_pids(&self, _app: &Path) -> Result<Vec<u32>, String> {
        let pattern = format!("skill-mcp-studio.app/Contents/MacOS/{PROCESS_NAME}");
        let (success, output) = command_output("pgrep", &["-f", &pattern])?;
        if !success {
            return Ok(Vec::new());
        }
        Ok(output
            .split_whitespace()
            .filter_map(|part| part.parse::<u32>().ok())
            .collect())
    }

    fn quit(&self, pids: &[u32]) -> Result<(), String> {
        for pid in pids {
            let _ = command_output("kill", &["-TERM", &pid.to_string()]);
        }
        thread::sleep(Duration::from_millis(200));
        Ok(())
    }

    fn spawn(&self, binary: &Path, home: &Path, log: &Path) -> Result<(), String> {
        let log_file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(log)
            .map_err(|error| format!("无法创建日志 {}：{error}", log.display()))?;
        let stderr = log_file
            .try_clone()
            .map_err(|error| format!("无法复制日志句柄：{error}"))?;
        let tmp = home.parent().unwrap_or(home).join("tmp");
        fs::create_dir_all(&tmp).map_err(|error| format!("无法创建临时目录：{error}"))?;
        Command::new(binary)
            .current_dir(home)
            .env("HOME", home)
            .env("TMPDIR", tmp)
            .env_remove("SMS_GUI_DEV")
            .stdout(std::process::Stdio::from(log_file))
            .stderr(std::process::Stdio::from(stderr))
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("无法启动 {}：{error}", binary.display()))
    }

    fn activate(&self) -> Result<(), String> {
        let script = format!(
            "tell application \"System Events\" to tell process \"{PROCESS_NAME}\" to set frontmost to true"
        );
        let _ = command_output("osascript", &["-e", &script])?;
        Ok(())
    }

    fn read_text(&self) -> Result<String, String> {
        let script = format!(
            "tell application \"System Events\"\n\
             tell process \"{PROCESS_NAME}\"\n\
             set out to \"\"\n\
             try\n\
             set uis to entire contents of window 1\n\
             repeat with e in uis\n\
             try\n\
             if role of e is \"AXStaticText\" then\n\
             set v to value of e\n\
             if v is not missing value then set out to out & (v as string) & linefeed\n\
             end if\n\
             end try\n\
             end repeat\n\
             end try\n\
             return out\n\
             end tell\n\
             end tell"
        );
        let (success, output) = command_output("osascript", &["-e", &script])?;
        Ok(if success { output } else { String::new() })
    }

    fn terminate(&self, app: &Path) -> Result<(), String> {
        let pids = self.running_pids(app)?;
        for pid in &pids {
            let _ = command_output("kill", &["-TERM", &pid.to_string()]);
        }
        if !pids.is_empty() {
            thread::sleep(Duration::from_millis(100));
        }
        for pid in self.running_pids(app)? {
            let _ = command_output("kill", &["-9", &pid.to_string()]);
        }
        Ok(())
    }
}

pub fn run(_root: &Path, args: &[String]) -> Result<(), String> {
    let Some(options) = parse_args(args)? else {
        println!("{}", usage());
        return Ok(());
    };
    if !cfg!(target_os = "macos") {
        return Err(
            "cold_start_unsupported: 冷启动检查仅在 macOS 发布机上运行，当前环境不满足".to_string(),
        );
    }
    let report = execute_with(&options, &MacOsHost, Duration::from_millis(500));
    match report.status {
        ColdStartStatus::Passed => {
            println!("✓ {}", report.detail);
            Ok(())
        }
        ColdStartStatus::Failed => Err(format!("cold_start_failed: {}", report.detail)),
        ColdStartStatus::Unsupported => Err(format!("cold_start_unsupported: {}", report.detail)),
    }
}
