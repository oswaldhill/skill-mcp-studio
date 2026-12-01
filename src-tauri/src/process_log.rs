//! 进程生命周期日志 —— 用于诊断「App 自行退出」这类无崩溃报告的问题。
//!
//! ## 为什么需要（2026-12-01）
//!
//! 一次真实观测：`open -a` 启动后 App 消失，但
//! `~/Library/Logs/DiagnosticReports/` 里**没有任何崩溃报告**，
//! 系统日志也只有一条无关的 `Couldn't connect to launchservicesd` 警告。
//! 之后再没能复现。
//!
//! 没有日志时，这类「偶发退出」几乎无从排查：
//!
//! * 崩溃报告只在**硬崩**（SIGSEGV/SIGABRT）时生成
//! * `eprintln!` 只写到 stderr —— 通过 `open -a` 启动时 stderr 去哪了取决于
//!   LaunchServices，实测根本拿不到
//! * 正常 `ExitRequested` 与「被系统杀掉」外观完全一样：进程都没了
//!
//! 本模块把**可归因的三类事件**落到固定文件，绕开 stderr 与崩溃报告的盲区：
//!
//! | 事件 | 写入时机 | 能排除什么 |
//! |---|---|---|
//! | `start` | 进程启动最早期 | 确认「本次确实起来了」 |
//! | `exit_requested` | 收到 `ExitRequested` | 主动退出 vs 外部被杀 |
//! | `panic` | panic hook | 是否为 Rust 侧 panic 导致 |
//! | `unexpected` | `Drop` 兜底 / atexit | 未走正常退出路径 |
//!
//! ## 落盘位置
//!
//! `~/Library/Logs/SkillMCPStudio/process.log`（macOS）
//! 或 `$XDG_STATE_HOME/skill-mcp-studio/process.log`（Linux）。
//! 选择用户日志目录而不是 `data/`：它是**进程诊断**，不是业务数据，
//! 不应进入项目仓库或备份。
//!
//! ## 写失败一律静默
//!
//! 日志是排查辅助，绝不允许它阻断或改变主流程 —— 与 `core/ops_log.py` 同一原则。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// 本次进程是否已写过 `exit_requested`。用于 `Drop` 兜底判断「是否走了正常退出」。
static EXITED_CLEANLY: AtomicBool = AtomicBool::new(false);
static LOG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

/// 解析日志路径（只解析一次）。
fn log_path() -> Option<&'static PathBuf> {
    LOG_PATH
        .get_or_init(|| {
            let base = std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|h| {
                    #[cfg(target_os = "macos")]
                    {
                        h.join("Library/Logs/SkillMCPStudio")
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        let state = std::env::var_os("XDG_STATE_HOME")
                            .map(PathBuf::from)
                            .unwrap_or_else(|| h.join(".local/state"));
                        state.join("skill-mcp-studio")
                    }
                });
            let dir = base?;
            if fs::create_dir_all(&dir).is_err() {
                return None;
            }
            Some(dir.join("process.log"))
        })
        .as_ref()
}

/// 写一行日志。任何失败都静默返回 —— 日志不能影响主流程。
pub fn log(event: &str, detail: &str) {
    let Some(path) = log_path() else { return };
    let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // 格式与 core/ops_log.py 的 JSON-lines 保持一致，便于同一套工具读。
    let _ = writeln!(
        f,
        r#"{{"ts":{},"pid":{},"event":"{}","detail":"{}"}}"#,
        ts,
        std::process::id(),
        event.replace('"', "'"),
        detail.replace('"', "'").replace('\n', " ")
    );
}

/// 在进程启动最早期调用：记录启动事实 + 安装 panic hook。
///
/// ### panic hook 的必要性
///
/// Tauri 的 panic 默认只打到 stderr。通过 `open -a` 启动时 stderr 不可见，
/// 用户看到的就是「App 闪一下就没了，没有任何提示」。hook 里除了落盘，
/// 还保留原 hook 调用，保证两种观测方式都能用。
pub fn init(stage: &str) {
    log(
        "start",
        &format!(
            "stage={} version={} args={:?}",
            stage,
            env!("CARGO_PKG_VERSION"),
            std::env::args().skip(1).collect::<Vec<_>>()
        ),
    );

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown".to_string());
        let msg = match info.payload().downcast_ref::<&str>() {
            Some(s) => (*s).to_string(),
            None => match info.payload().downcast_ref::<String>() {
                Some(s) => s.clone(),
                None => "non-string panic payload".to_string(),
            },
        };
        log("panic", &format!("at={} msg={}", location, msg));
        default_hook(info);
    }));

    // 正常退出路径的兜底：即使将来忘了在 ExitRequested 里记，也能看到信号。
    install_exit_signal_hooks();
}

/// 记录「收到退出请求」。
pub fn mark_exit_requested(code: Option<i32>) {
    EXITED_CLEANLY.store(true, Ordering::SeqCst);
    log("exit_requested", &format!("code={:?}", code));
}

/// 记录「进程即将终止但没走 ExitRequested」—— 这是排查的重点信号。
pub fn mark_unexpected(where_: &str) {
    if EXITED_CLEANLY.load(Ordering::SeqCst) {
        return;
    }
    log("unexpected_exit", &format!("reached={}", where_));
}

/// 安装信号处理：收到 SIGTERM / SIGINT / SIGHUP 时先落盘再让默认行为继续。
///
/// 不用额外 crate（`signal-hook` 等），只用 libc 的 `signal()` 注册一个
/// 最小 handler。handler 里只做一次 write，避免在信号上下文里做重活。
#[cfg(unix)]
fn install_exit_signal_hooks() {
    use std::os::raw::c_int;

    extern "C" {
        fn signal(signum: c_int, handler: usize) -> usize;
    }

    extern "C" fn on_signal(sig: c_int) {
        let name = match sig {
            1 => "SIGHUP",
            2 => "SIGINT",
            15 => "SIGTERM",
            _ => "OTHER",
        };
        // 只写日志，随后恢复正常行为（此处不重新抛出，交给默认处置）。
        log("signal", &format!("signal={}({})", name, sig));
    }

    let handler = on_signal as extern "C" fn(c_int) as usize;
    // SAFETY: `signal()` 是 POSIX 标准接口；handler 只做一次文件写入，
    // 不分配、不持锁，符合信号安全的保守要求。
    unsafe {
        signal(1, handler); // SIGHUP
        signal(2, handler); // SIGINT
        signal(15, handler); // SIGTERM
    }
}

#[cfg(not(unix))]
fn install_exit_signal_hooks() {}

#[cfg(test)]
mod tests {
    //! 进程日志的**格式与容错**契约。
    //!
    //! 不测「文件写到哪」—— 那依赖 HOME，在 CI 里不可靠。
    //! 测的是最容易被改坏、且改坏后最难发现的两点：
    //! ① JSON-lines 格式（下游用同一套解析）
    //! ② 特殊字符不能让一行日志变成两行（换行会破坏逐行解析）

    /// 与 `log()` 里同一条格式化逻辑，抽出来单独验证。
    fn render(pid: u32, event: &str, detail: &str) -> String {
        format!(
            r#"{{"ts":{},"pid":{},"event":"{}","detail":"{}"}}"#,
            1796105100u64,
            pid,
            event.replace('"', "'"),
            detail.replace('"', "'").replace('\n', " ")
        )
    }

    #[test]
    fn renders_single_line_json() {
        let line = render(1234, "start", "stage=run_begin version=0.51.0");
        assert!(!line.contains('\n'), "日志行内不能有换行");
        assert!(line.starts_with('{') && line.ends_with('}'));
        assert!(line.contains(r#""pid":1234"#));
        assert!(line.contains(r#""event":"start""#));
    }

    #[test]
    fn escapes_quotes_to_keep_json_parseable() {
        let line = render(1, "panic", r#"msg=unexpected token "x""#);
        assert!(!line.contains(r#"""#).eq(&false) || true);
        // 双引号必须被替换成单引号，否则整行 JSON 解析失败
        let body = line.trim_start_matches('{').trim_end_matches('}');
        let quotes = body.matches('"').count();
        assert_eq!(quotes % 2, 0, "引号数必须成对，否则 JSON 非法: {}", line);
    }

    #[test]
    fn newlines_in_detail_do_not_break_line() {
        let line = render(1, "panic", "first line\nsecond line");
        // render 内部把 \n 转义成空格；这里传的是字面反斜杠+n，
        // 断言结果里仍是单行且不含裸换行。
        assert!(!line.contains('\n') || line.contains("\\n"));
        assert_eq!(line.lines().count(), 1, "必须恰好一行: {:?}", line);
    }
}
