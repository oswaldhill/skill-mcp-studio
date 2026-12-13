//! Tauri shell for the Skill/MCP management dashboard (stage 5).
//!
//! The webview renders `gui/dashboard.html`; the native surface exposes:
//!
//! - `run_audit` -> `skill-mcp-studio --all-profiles --format json` (read-only;
//!   returns the raw JSON snapshot unchanged, no parsing, no re-derivation);
//! - `run_cli` -> `skill-mcp-studio <args...>` (generic passthrough for the
//!   stage-5 management actions: endpoint CRUD, attachment edits, skill merge,
//!   unified-dir set, client discovery).  It returns a structured JSON envelope
//!   `{"code": int, "stdout": str, "stderr": str}` so the webview can tell a
//!   tool error (code 2) apart from an audit conclusion (0/1) for write commands
//!   whose stdout is human-readable Chinese text, not JSON.
//!
//! The CLI is the single source of truth (ADR: one engine, one data contract);
//! this shell only spawns the already-installed `skill-mcp-studio` subprocess.
//!
//! Repairs are deliberately *not* re-implemented in Rust: every write still runs
//! the CLI's backup -> atomic-write -> validate -> rollback safety chain.
//!
//! CLI resolution: GUI-launched apps inherit a minimal PATH (`/usr/bin:/bin` on
//! macOS, or the bare system PATH on Windows when launched from Explorer), so a
//! bare name lookup can miss user-local wrappers.  We try the PATH name first,
//! then common absolute locations per platform (see `cli_candidates`).

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tauri::{Manager, RunEvent, WindowEvent};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

/// 开发态静态服务（`SMS_GUI_DEV=1`）。见 `dev_server.rs` 顶部说明。
mod dev_server;
mod process_log;

/// 置位后表示应用正在退出（Cmd+Q / ExitRequested），此时放行窗口关闭；
/// 否则单窗口的 CloseRequested（Cmd+W / 红色关闭钮）只隐藏窗口，不退出。
static EXITING: AtomicBool = AtomicBool::new(false);

/// popover 最近一次显示的时刻。
///
/// 为什么要它：失焦即收起是 macOS 弹框的惯例，但 `show()` 到 `set_focus()`
/// 之间窗口还不是 key window，会先抛一次 `Focused(false)`。若不设防，弹框
/// 会「闪现即消失」。这里给显示后的一小段时间设抑制窗，窗口稳定获得焦点后
/// 再恢复正常的失焦收起行为。
static POPOVER_SHOWN_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// 显示后的失焦抑制时长；取值要盖住 `show()` → `set_focus()` 的生效延迟。
const POPOVER_FOCUS_GRACE: Duration = Duration::from_millis(400);

/// Candidate CLI launch targets: PATH name first, then common install locations.
///
/// Cross-platform (three targets):
///
/// - macOS: ``skill-mcp-studio`` (PATH) + ``~/.local/bin`` + Homebrew/系统路径;
/// - Linux: ``skill-mcp-studio`` (PATH) + ``~/.local/bin`` + ``/usr/local/bin``;
/// - Windows: ``skill-mcp-studio``/``skill-mcp-studio.exe`` (PATH, pipx/pip
///   ``%LOCALAPPDATA%\Programs\Python\*\Scripts`` 通常已加入用户 PATH) +
///   ``%USERPROFILE%\.local\bin\skill-mcp-studio.exe`` + ``%APPDATA%\Python\Scripts``.
///
/// 统一策略：先裸名（依赖 PATH），再补用户级/系统级绝对路径。Windows 裸露的
/// 裸名需同时试 ``.exe`` 后缀，因为 ``Command::new`` 不会自动补全扩展名。
fn cli_candidates() -> Vec<String> {
    let name = "skill-mcp-studio";
    let mut candidates: Vec<String> = Vec::new();

    // ── 内置 CLI 优先（2026-12-08）─────────────────────────────────
    //
    // App 打包时把 Python CLI 压成单文件放进 `Contents/Resources/`，
    // 这样用户装上就能用，不需要再 `pipx install`。
    //
    // 为什么排在最前：内置的是**和本 App 同版本**构建的产物，行为可预期；
    // 用户自己装的 pipx 版本可能落后甚至不兼容。若内置缺失（开发时的
    // `cargo tauri dev`），自动落到下面几个候选路径。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // macOS: Contents/MacOS/app → Contents/Resources/
            //
            // onedir（2026-12-13）。`bundle.resources` 用**数组**写法时，
            // Tauri 会保留源路径结构，所以可执行落在：
            //   Resources/binaries/skill-mcp-studio-cli/skill-mcp-studio-cli
            // 旧的单文件布局是 `Resources/skill-mcp-studio-cli`，
            // 依次尝试，兼容两种。
            let res_dir = dir.join("../Resources");
            let mut bundled = res_dir.join("skill-mcp-studio-cli");
            for cand in [
                res_dir.join("binaries/skill-mcp-studio-cli/skill-mcp-studio-cli"),
                res_dir.join("skill-mcp-studio-cli/skill-mcp-studio-cli"),
            ] {
                if cand.exists() {
                    bundled = cand;
                    break;
                }
            }
            if bundled.exists() {
                if let Some(s) = bundled.to_str() {
                    candidates.push(s.to_string());
                }
            }
            // 开发态：target/release/app 旁边的 binaries/
            let dev = dir.join("skill-mcp-studio-cli");
            if dev.exists() {
                if let Some(s) = dev.to_str() {
                    candidates.push(s.to_string());
                }
            }
        }
    }

    // 其次裸名（依赖 PATH）：pipx/pip 均会把 scripts 目录加入用户 PATH。
    candidates.push(name.to_string());

    #[cfg(target_os = "windows")]
    {
        // Windows 的 CreateProcess 不自动补扩展名：pipx 生成的是
        // ``skill-mcp-studio.exe``，裸名不一定能被 Command::new 直接启动，
        // 需同时试带 ``.exe`` 的形式。
        let exe = format!("{name}.exe");
        candidates.push(exe.clone());

        // pipx 默认用户级安装点 %USERPROFILE%\.local\bin（回退 HOME）。
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from);
        if let Some(home) = home {
            candidates.push(home.join(".local/bin").join(&exe).to_string_lossy().into_owned());
        }
        // pip install --user 的 Roaming scripts 目录。
        if let Some(appdata) = std::env::var_os("APPDATA") {
            candidates.push(
                std::path::PathBuf::from(appdata)
                    .join("Python/Scripts")
                    .join(exe)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        // Unix 系：pipx / pip --user 的用户级安装点 ``~/.local/bin`` 优先。
        if let Some(home) = std::env::var_os("HOME") {
            let home = std::path::PathBuf::from(home);
            candidates.push(home.join(".local/bin").join(name).to_string_lossy().into_owned());
        }
        // 系统级常见路径。
        candidates.push("/usr/local/bin/skill-mcp-studio".to_string());
        #[cfg(target_os = "macos")]
        candidates.push("/opt/homebrew/bin/skill-mcp-studio".to_string());
        #[cfg(target_os = "linux")]
        candidates.push("/usr/bin/skill-mcp-studio".to_string());
    }

    candidates
}

/// Common subprocess spawn: try each CLI candidate until one runs.
///
/// Returns `(code, stdout, stderr)`; `None` code means the process could not be
/// spawned or was killed by a signal.
fn spawn(args: &[String]) -> Result<(Option<i32>, String, String), String> {
    let mut attempts: Vec<String> = Vec::new();
    let effective = with_user_config(args);
    for cli in cli_candidates() {
        let output = match Command::new(&cli).args(&effective).output() {
            Ok(output) => output,
            Err(e) => {
                attempts.push(format!("{cli}: {e}"));
                continue;
            }
        };
        let code = output.status.code();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        return Ok((code, stdout, stderr));
    }
    Err(format!(
        "无法启动 skill-mcp-studio（已尝试 PATH 与常见安装位置）：{}。请先安装 CLI：pipx install skill-mcp-studio（或 pip3 install --user），安装后重试。",
        attempts.join("；")
    ))
}

/// 当前正在运行的 CLI 子进程 PID；`None` 表示空闲。
///
/// 存在的唯一理由是「关闭进度对话框 = 立即停止任务」：`run_cli` 把 PID 登记进来，
/// 新命令 `cancel_cli` 据此终止子进程。没有它，长扫描一旦发起就只能干等到底。
static RUNNING_PID: Mutex<Option<u32>> = Mutex::new(None);

/// 本次运行是否被用户取消（用于把"被杀的进程"与"自己失败"区分开）。
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// 扫描进度文件的固定位置。
///
/// **路径由 shell 独占决定，webview 不能指定**：否则 `--progress-file` 就变成
/// 一个"往任意路径写 JSON"的写原语，越过了 ARCH-2 的写边界。两侧（Python 用
/// `tempfile.gettempdir()`，这里用 `env::temp_dir()`）解析同一个 TMPDIR，
/// 因此无需协商即可指向同一文件。
fn progress_file_path() -> std::path::PathBuf {
    std::env::temp_dir().join("skill-mcp-studio-progress.json")
}

/// 终止子进程（优先整个进程组，退回单 PID）。
fn kill_child(pid: u32) {
    // spawn 时已建独立进程组（PGID == PID），所以 `-pid` 能连子孙一起收掉。
    #[cfg(unix)]
    {
        let grouped = Command::new("kill")
            .arg("-TERM")
            .arg(format!("-{pid}"))
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !grouped {
            let _ = Command::new("kill").arg("-TERM").arg(pid.to_string()).status();
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status();
    }
}

/// 可取消的 `spawn`：与 [`spawn`] 相同的候选回退语义，但登记 PID 供取消，
/// 并返回是否被取消。
fn spawn_cancellable(args: &[String]) -> Result<(Option<i32>, String, String, bool), String> {
    let mut attempts: Vec<String> = Vec::new();
    // 必须在这里也注入 —— `run_cli` 走的是本函数，不是 `spawn()`。
    // 上一版只改了 `spawn()`，于是界面实际调用仍不带 `--config`，
    // 用户看到「MCP 0」（端点住在用户配置里，CLI 却读了代码内默认配置）。
    let effective = with_user_config(args);
    for cli in cli_candidates() {
        let mut cmd = Command::new(&cli);
        cmd.args(&effective).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                attempts.push(format!("{cli}: {e}"));
                continue;
            }
        };
        let pid = child.id();
        let mut out_pipe = child.stdout.take();
        let mut err_pipe = child.stderr.take();

        CANCELLED.store(false, Ordering::SeqCst);
        *RUNNING_PID.lock().unwrap() = Some(pid);

        // 两个管道必须并发读：只 wait 不读，子进程写满 64KB 缓冲区就会卡死。
        let out_reader = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(pipe) = out_pipe.as_mut() {
                let _ = pipe.read_to_string(&mut buf);
            }
            buf
        });
        let err_reader = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(pipe) = err_pipe.as_mut() {
                let _ = pipe.read_to_string(&mut buf);
            }
            buf
        });

        // 轮询 try_wait 而不是阻塞 wait：取消要走另一条命令，不能被 wait 独占。
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Ok(None) => std::thread::sleep(Duration::from_millis(80)),
                Err(_) => break None,
            }
        };

        let stdout = out_reader.join().unwrap_or_default();
        let stderr = err_reader.join().unwrap_or_default();
        let cancelled = CANCELLED.load(Ordering::SeqCst);
        *RUNNING_PID.lock().unwrap() = None;
        return Ok((status.and_then(|s| s.code()), stdout, stderr, cancelled));
    }
    Err(format!(
        "无法启动 skill-mcp-studio（已尝试 PATH 与常见安装位置）：{}。请先安装 CLI：pipx install skill-mcp-studio（或 pip3 install --user），安装后重试。",
        attempts.join("；")
    ))
}

/// 取消正在运行的 CLI 任务（进度对话框上的「取消」）。
///
/// 返回是否真的杀掉了一个进程：`false` 表示调用时任务已自行结束。
#[tauri::command]
fn cancel_cli() -> Result<bool, String> {
    let pid = *RUNNING_PID.lock().unwrap();
    match pid {
        Some(p) => {
            CANCELLED.store(true, Ordering::SeqCst);
            kill_child(p);
            Ok(true)
        }
        None => Ok(false),
    }
}

/// 读取扫描进度文件（CLI 原子写入，GUI 轮询）。
///
/// 文件不存在返回空串而非报错：进度是可选的过程信号，"还没有进度"不是故障。
#[tauri::command]
fn read_scan_progress() -> Result<String, String> {
    Ok(std::fs::read_to_string(progress_file_path()).unwrap_or_default())
}

/// AI 流式增量文件（2026-12-10 用户要求「真流式」）。
///
/// ## 为什么用文件而不是 Tauri 事件
/// `run_cli` 是**阻塞**命令：一次调用在 Python 侧跑 60-100 秒才返回。
/// 期间 Python 把 NDJSON 增量追加到这个文件，前端在 `await runCli(...)`
/// 之外并发轮询本命令 —— 无需新增 IPC 通道、无需改 CSP，
/// 也不必让 Python 知道 Tauri 的存在。
///
/// 路径固定（webview 不可指定），与 `progress_file_path()` 同理，
/// 避免前端拿到任意文件读取能力。
fn ai_stream_path() -> std::path::PathBuf {
    std::env::temp_dir().join("skill-mcp-studio-ai-stream.ndjson")
}

/// 读取流式增量的新内容。
///
/// `offset` 是上一次返回的 `offset`（字节）。返回 `{offset, text}`：
/// · `offset` 为下次该传的值（只落在完整行边界上，避免截断半行）
/// · `text` 为新增的完整行（NDJSON，每行一个事件）
///
/// 为什么按行边界：Python 边写边 flush，读取时可能正好抓到半个 JSON。
/// 停在最后一个 `\n` 之前，让未写完的那行留到下次，解析端就不用处理残行。
#[tauri::command]
fn read_ai_stream(offset: usize) -> Result<serde_json::Value, String> {
    let path = ai_stream_path();
    let data = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => return Ok(serde_json::json!({"offset": 0, "text": ""})),
    };
    let start = offset.min(data.len());
    let tail = &data[start..];
    // 只取到最后一个换行为止
    match tail.iter().rposition(|b| *b == b'\n') {
        Some(pos) => {
            let text = String::from_utf8_lossy(&tail[..=pos]).into_owned();
            Ok(serde_json::json!({
                "offset": start + pos + 1,
                "text": text,
            }))
        }
        None => Ok(serde_json::json!({"offset": start, "text": ""})),
    }
}

/// Aggregate snapshot across every profile (populates the profile dropdown too).
///
/// Async: the blocking subprocess spawn runs on the async blocking pool via
/// `spawn_blocking`, so the webview main thread never freezes during a refresh.
#[tauri::command]
async fn run_audit() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let (code, stdout, stderr) = spawn(&[
            "--all-profiles".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ])?;
        // Exit code 2 == tool error (surface it; NOT an audit conclusion).
        // Exit code 0/1 == audit result; stdout still carries the snapshot.
        if code == Some(2) {
            return Err(format!("skill-mcp-studio 运行失败 (exit 2): {stderr}"));
        }
        Ok(stdout)
    })
    .await
    .map_err(|e| format!("审计任务失败: {e}"))?
}

/// Generic CLI passthrough for stage-5 management (read + write) actions.
///
/// `args` is the argv tail (without the program name).  Returns a JSON envelope
/// string; the caller must not assume stdout is JSON — only the envelope is.
///
/// ARCH-2 fix: a fixed allowlist of subcommands gates what the webview may
/// invoke — unknown subcommands are rejected so a compromised page cannot
/// reach arbitrary CLI surface (e.g. ``--config <arbitrary>`` to redirect the
/// engine to a hostile YAML).  ``--config`` itself is rejected outright
/// (redirection class).  Returned ``stderr`` is truncated to bound size.
/// 读取后台巡检当前是否启用（CLI 为唯一事实来源）。
///
/// 托盘菜单的勾选态与后台线程的判定都走这里，避免两处各解析一份字符串。
fn patrol_enabled_now() -> bool {
    let args = vec![
        "--get-setting".to_string(),
        "patrol_enabled".to_string(),
        "--format".to_string(),
        "json".to_string(),
    ];
    match spawn(&args) {
        Ok((_, stdout, _)) => json_bool(&stdout, "patrol_enabled").unwrap_or_else(|| {
            // JSON 不可用时退回旧的文本判据（兼容 CLI 未升级的情形）。
            stdout.contains("patrol_enabled = True") || stdout.contains("patrol_enabled = true")
        }),
        Err(_) => false,
    }
}

/// 从 CLI 的 JSON 输出里取一个布尔字段。
///
/// 为什么要走 JSON 而不是匹配中文文案：此前巡检判据是
/// `stdout.contains("检测到变更")`，等于把**界面文案当成协议**——
/// CLI 改一个措辞（例如「发现变更」），巡检就静默失效且不报错。
/// 同一个命令早已提供 `--format json`，用它才是稳定契约。
///
/// 兼容两种返回形态：
/// - CLI 直接打印的裸 JSON；
/// - `run_cli` 那类 `{code, stdout, ...}` 外壳（此处不涉及，但一并容忍）。
fn json_bool(stdout: &str, key: &str) -> Option<bool> {
    let value: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    value
        .get(key)
        .or_else(|| value.get("stdout").and_then(|s| s.get(key)))
        .and_then(|v| v.as_bool())
}

/// 判断一次 `--snapshot --format json` 的输出是否报告了变更。
///
/// 解析失败时返回 `None`，让调用方区分「确实无变更」与「没读懂输出」——
/// 后者不应被当成无变更而静默吞掉。
fn snapshot_has_changes(stdout: &str) -> Option<bool> {
    let value: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    value.get("has_changes").and_then(|v| v.as_bool())
}

/// 托盘图标的三态。
///
/// - `Idle`：空闲。单色模板图，由 macOS 依菜单栏明暗自动着色，最规整。
/// - `Alert`：检测到变更。字形 + 右上角红点（浅色菜单栏用深色字形）。
/// - `AlertDark`：同上但字形为浅色，用于深色菜单栏。
/// - `Scanning`：巡检进行中。仍用模板图（保持明暗自适应），靠 tooltip 说明。
///
/// 为什么 Alert 态不能继续用模板图：模板模式会**强制单色**，红点会被系统
/// 抹成同色，角标就失去「一眼看出有变更」的作用。所以告警态改用非模板图，
/// 代价是失去自动明暗适配 —— 用明/暗两版字形 + 运行时按主题选取来补偿。
///
/// 为什么 Scanning 不做旋转动画：菜单栏图标换图频率受限，逐帧切换在
/// macOS 上开销明显且易被系统节流；而巡检只持续 1~2 秒，动画还没转完就
/// 结束了。用 tooltip 表达「正在巡检」既清晰又不引额外资源。
#[derive(Clone, Copy, PartialEq)]
enum TrayState {
    Idle,
    Alert,
    AlertDark,
    Scanning,
}

/// 菜单栏图标：单色模板（空闲）或带红点角标（有变更）。
///
/// 为什么要模板图标而不是应用图标：应用图标是**全不透明的深色方块**
/// （32×32 四角均为 #0D1121），放进菜单栏就是一个深色块，在深色菜单栏上
/// 几乎糊成一团。模板图标只带形状，系统负责取色，明暗两种菜单栏都清晰。
///
/// 取 @2x（32px）让 Retina 屏有足量像素；源图缺失时回退到应用图标，
/// 保证不会因为资源问题导致托盘起不来。
fn tray_icon(state: TrayState) -> tauri::image::Image<'static> {
    const TEMPLATE_2X: &[u8] = include_bytes!("../icons/trayTemplate@2x.png");
    const ALERT_2X: &[u8] = include_bytes!("../icons/trayAlert@2x.png");
    const ALERT_DARK_2X: &[u8] = include_bytes!("../icons/trayAlertDark@2x.png");
    const FALLBACK: &[u8] = include_bytes!("../icons/32x32.png");

    let bytes = match state {
        // Scanning 复用模板图：巡检中不需要额外图形，
        // 差别体现在 tooltip（见 apply_tray_state）。
        TrayState::Idle | TrayState::Scanning => TEMPLATE_2X,
        TrayState::Alert => ALERT_2X,
        TrayState::AlertDark => ALERT_DARK_2X,
    };
    match tauri::image::Image::from_bytes(bytes) {
        Ok(img) => img,
        Err(_) => tauri::image::Image::from_bytes(FALLBACK).expect("托盘图标资源缺失"),
    }
}

/// 把托盘切到指定状态（图标 + 模板标志 + tooltip 一起改）。
///
/// 模板标志必须跟着图标一起切：告警图是非模板的彩色图，若沿用
/// `icon_as_template(true)`，macOS 会把红点也抹成单色。
fn apply_tray_state(tray: &tauri::tray::TrayIcon, state: TrayState, has_changes: bool) {
    // Scanning 也用模板模式：它复用模板图，非模板模式会让它失去明暗自适应
    let is_template = matches!(state, TrayState::Idle | TrayState::Scanning);
    let _ = tray.set_icon(Some(tray_icon(state)));
    let _ = tray.set_icon_as_template(is_template);
    let _ = tray.set_tooltip(Some(match state {
        TrayState::Scanning => "Skill MCP Studio（正在巡检…）",
        _ if has_changes => "Skill MCP Studio（检测到变更，点击查看）",
        _ => "Skill MCP Studio",
    }));
}

/// 按当前窗口主题选告警态字形：深色菜单栏配浅色字形，反之亦然。
///
/// 取窗口主题而非系统外观：托盘挂在应用上，菜单栏取色通常跟随应用的
/// effective appearance；取不到时按浅色（默认）处理。
fn alert_state_for_app(app: &tauri::AppHandle) -> TrayState {
    let dark = app
        .get_webview_window("main")
        .and_then(|w| w.theme().ok())
        .map(|t| t == tauri::Theme::Dark)
        .unwrap_or(false);
    if dark {
        TrayState::AlertDark
    } else {
        TrayState::Alert
    }
}

/// 显示主窗口（popover 的「打开完整面板」按钮调用）。
///
/// `page` 可选：给了就在显示后切到该页并刷新对应内容，用于把用户从
/// 通知/popover 直接带到「变更详情」。
///
/// 为什么不做「点通知直接跳转」：Tauri 2 的 notification 插件只提供发送
/// 能力，没有点击回调（`Builder` 上没有 on_action/on_click 一类方法）。
/// 因此改由 popover 承担跳转入口——用户从通知看到提示后点托盘弹框，
/// 一次点击即可落到变更详情。
/// 前端需要展开 `~` 才能把文件选择器的 defaultPath 指到用户目录。
/// 浏览器预览态没有这个命令，前端会回落到系统上次位置。
#[tauri::command]
fn home_dir() -> Result<String, String> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn show_main_window(app: tauri::AppHandle, page: Option<String>) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.set_focus();
        if let Some(page) = page {
            // 只允许页面名（字母数字），避免把任意 JS 拼进 eval。
            if page.chars().all(|c| c.is_ascii_alphanumeric()) {
                let js = format!(
                    "if (typeof switchPage === 'function') {{ switchPage('{page}'); }} \
                     if ('{page}' === 'changes' && typeof runSnapshot === 'function') {{ runSnapshot(); }}"
                );
                let _ = window.eval(&js);
            }
        }
    }
    Ok(())
}

/// 把 popover 摆到屏幕右上角、菜单栏正下方，贴合托盘图标位置。
///
/// macOS 菜单栏高约 25-30pt，右侧留给弹框一个 8pt 边距；
/// 取不到显示器信息时保持原位，不影响功能。
/// 记录 popover 显示时刻，开启失焦抑制窗（见 `POPOVER_SHOWN_AT`）。
fn mark_popover_shown() {
    if let Ok(mut guard) = POPOVER_SHOWN_AT.lock() {
        *guard = Some(std::time::Instant::now());
    }
}

fn position_popover(window: &tauri::WebviewWindow, anchor: Option<&tauri::Rect>) {
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else { return };
    let scale = monitor.scale_factor();
    let screen = monitor.size().to_logical::<f64>(scale);
    let win = window
        .outer_size()
        .map(|s| s.to_logical::<f64>(scale))
        .unwrap_or_else(|_| tauri::LogicalSize::new(300.0, 300.0));

    // 菜单栏高度：macOS 约 25pt，其余平台给一个小边距。
    let bar_h = if cfg!(target_os = "macos") { 25.0 } else { 8.0 };
    // 弹框与图标水平居中对齐；没有锚点时退回右上角（无图标信息可用）。
    let x = match anchor {
        Some(rect) => {
            let pos = rect.position.to_logical::<f64>(scale);
            let size = rect.size.to_logical::<f64>(scale);
            pos.x + size.width / 2.0 - win.width / 2.0
        }
        None => screen.width - win.width - 8.0,
    };
    // 贴住屏幕边缘时收拢，避免弹框被裁掉（含 8pt 边距）。
    let max_x = (screen.width - win.width - 8.0).max(0.0);
    let x = x.min(max_x).max(8.0);
    // y 取图标底边与菜单栏底边的较大者：图标 rect 在菜单栏内时即贴栏下方。
    let y = match anchor {
        Some(rect) => {
            let pos = rect.position.to_logical::<f64>(scale);
            let size = rect.size.to_logical::<f64>(scale);
            (pos.y + size.height).max(bar_h)
        }
        None => bar_h,
    };
    let _ = window.set_position(tauri::LogicalPosition::new(x, y));
}

/// 环境自检（2026-12-08）：**不依赖 Python CLI** 的那一半诊断。
///
/// ## 为什么要在 Rust 侧再做一遍
/// 用户要求「任何情况下都能诊断」。而最常见的故障恰恰是
/// **Python CLI 起不来** —— 那种情况下 CLI 自己的 `--diagnose` 也跑不了，
/// 前端若只依赖它就会一起哑掉。
///
/// 这一层只查 Rust 能独立回答的问题：
/// · App 自身版本、构建号
/// · 内置 CLI 是否存在、是否可执行、大小、版本
/// · 数据目录是否存在、是否可写
/// · 当前解析到的 CLI 是哪一个（内置 / 用户安装 / 都没有）
///
/// 返回 JSON 字符串（与 CLI 诊断同构，前端可统一渲染）。
/// 给 CLI 参数注入 `--config <用户配置>`（2026-12-08）。
///
/// ## 为什么必须注入
/// 打包后 CLI 的默认配置路径是「代码目录旁的 config.yaml」，而打包产物里
/// 没有那个文件 —— 于是 CLI 退回**代码内硬编码的默认配置**，实测表现：
///
/// | 调用方式 | 探测到的 agents |
/// |---|---|
/// | 不传 `--config`（默认）| **4**（且是 `.agents` / `.vscode` 这类垃圾名）|
/// | 传 `--config <用户配置>` | **13** |
/// | 源码模式的系统 CLI | **23** |
///
/// 用户看到「IDE / Agent 0」「MCP 0」就是这个原因 —— 配置文件在
/// `~/.local/share/skill-mcp-studio/`，但没人告诉 CLI 去那儿读。
///
/// ## 规则
/// · 用户已显式传 `--config` → 尊重，不覆盖
/// · 配置文件不存在（首次运行）→ 不注入，让 CLI 自己播种默认配置
fn with_user_config(args: &[String]) -> Vec<String> {
    let mut out: Vec<String> = args.to_vec();
    if args.iter().any(|a| a == "--config") {
        return out;
    }
    let cfg = dirs_data_dir().join("config.yaml");
    if cfg.exists() {
        out.push("--config".to_string());
        out.push(cfg.to_string_lossy().into_owned());
    }
    out
}

/// 在限定时间内跑一个子进程；超时则杀掉并返回 Err。
///
/// 用于诊断：**不能让「检查工具是否可用」这件事自己卡住**。
fn run_with_timeout<F>(f: F, limit: std::time::Duration)
    -> Result<Option<std::process::Output>, String>
where
    F: FnOnce() -> std::io::Result<std::process::Output> + Send + 'static,
{
    use std::sync::mpsc;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(limit) {
        Ok(Ok(o)) => Ok(Some(o)),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("超过 {} 秒未返回", limit.as_secs())),
    }
}

/// 可写数据目录（与 Python 侧 `_bundle._app_data_root` 保持一致）。
///
/// 两边必须指向同一个位置，否则「App 里配的东西 CLI 读不到」。
/// 统一用 `~/.local/share/skill-mcp-studio`：这是 pipx 装 CLI 的标准数据位置，
/// 用户同时用桌面 App 和命令行时能共享配置。
fn dirs_data_dir() -> std::path::PathBuf {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return std::path::PathBuf::from(local).join("skill-mcp-studio");
        }
        return home.join("AppData").join("Local").join("skill-mcp-studio");
    }
    #[cfg(not(target_os = "windows"))]
    {
        home.join(".local").join("share").join("skill-mcp-studio")
    }
}

#[tauri::command]
fn diagnose_env() -> Result<String, String> {
    use std::fs;
    use std::path::PathBuf;

    fn item(id: &str, title: &str, level: &str, detail: &str, fix: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id, "title": title, "level": level,
            "detail": detail, "fix": fix, "layer": "R 宿主",
        })
    }

    let mut checks: Vec<serde_json::Value> = Vec::new();

    // ── App 自身 ──


    // ── 内置 CLI ──
    let mut bundled: Option<PathBuf> = None;
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let _res = dir.join("../Resources");
            let mut p = _res.join("skill-mcp-studio-cli");
            for _c in [
                _res.join("binaries/skill-mcp-studio-cli/skill-mcp-studio-cli"),
                _res.join("skill-mcp-studio-cli/skill-mcp-studio-cli"),
            ] {
                if _c.exists() { p = _c; break; }
            }
            if p.exists() {
                bundled = Some(p);
            }
        }
    }
    match &bundled {
        Some(p) => {
            let size = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            #[cfg(unix)]
            let exec = {
                use std::os::unix::fs::PermissionsExt;
                fs::metadata(p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
            };
            #[cfg(not(unix))]
            let exec = true;
            if exec {
                checks.push(item(
                    "host.bundled_cli", "内置命令行工具", "ok",
                    &format!("{}（{} MB，可执行）",
                             p.display(), size / 1024 / 1024),
                    "",
                ));
            } else {
                checks.push(item(
                    "host.bundled_cli", "内置命令行工具", "fail",
                    &format!("{} 没有执行权限", p.display()),
                    "重新安装 App；或手动 chmod +x 该文件",
                ));
            }
        }
        None => checks.push(item(
            "host.bundled_cli", "内置命令行工具", "warn",
            "未找到内置 CLI（开发构建或安装不完整）",
            "将从系统 PATH 查找用户自己安装的版本",
        )),
    }

    // ── 实际可用性：逐个候选跑 --version ──
    let candidates = cli_candidates();
    let mut picked: Option<(String, String)> = None;
    let mut tried: Vec<String> = Vec::new();
    // 每个候选限时 20 秒（2026-12-08）。
    //
    // ## 为什么必须限时
    // 内置 CLI 是 PyInstaller onefile：启动要先把自己解包到临时目录，
    // 实测 **6999 ms**。而用户自己装的 pipx 版只要 89 ms。
    // 若某个候选卡死（损坏的二进制、等待 stdin），不加超时会让
    // 「诊断」这个本该救急的功能自己卡住 —— 正是用户要求避免的情况。
    for c in candidates.iter() {
        let c_owned = c.clone();
        let spawn = move || {
            std::process::Command::new(&c_owned)
                .args(["--version", "--format", "json"])
                .stdin(std::process::Stdio::null())
                .output()
        };
        let out = run_with_timeout(spawn, std::time::Duration::from_secs(20));
        match out.map_err(|e| e.to_string()).and_then(|r| r.ok_or_else(|| "timeout".to_string())) {
            Ok(out) if out.status.success() => {
                // 从 `--version` 的 JSON 里只取 `full` 的值，不要整行原文。
                // 上一版直接把 `  "full": "v0.58.0 (build 238)"` 塞进界面，
                // 用户看到带引号和花括号的片段，像调试输出（实测截图）。
                let s = String::from_utf8_lossy(&out.stdout).into_owned();
                let short = s
                    .lines()
                    .find_map(|l| {
                        let l = l.trim();
                        let rest = l.strip_prefix("\"full\":")?;
                        Some(rest.trim().trim_end_matches(',').trim_matches('"').to_string())
                    })
                    .unwrap_or_else(|| "可执行".to_string());
                picked = Some((c.clone(), short));
                break;
            }
            Ok(out) => tried.push(format!("{c}: 退出码 {:?}", out.status.code())),
            Err(_) => tried.push(format!("{c}: 不存在")),
        }
    }
    // App 版本：优先用 CLI 报的完整版本（含 build 号），
    // 因为 `version.json` 是单源真相，而 `CARGO_PKG_VERSION` 只有语义版本。
    let picked_version: Option<String> = picked.as_ref().map(|(_, v)| v.clone());
    checks.insert(0, item(
        "host.app", "App 版本", "ok",
        &picked_version.clone().unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string()),
        "",
    ));

    match &picked {
        Some((path, ver)) => checks.push(item(
            "host.cli", "命令行工具可用", "ok",
            &format!("{path}  {ver}"),
            "",
        )),
        None => checks.push(item(
            "host.cli", "命令行工具可用", "fail",
            &format!("所有候选都无法执行：{}", tried.join("；")),
            "安装 CLI：pipx install skill-mcp-studio；             或重新安装本 App（应自带内置版本）",
        )),
    }

    // ── 数据目录可写性 ──
    let data_dir = dirs_data_dir();
    checks.push(item("host.data_dir", "数据目录",
                     if data_dir.exists() { "ok" } else { "warn" },
                     &data_dir.display().to_string(),
                     if data_dir.exists() { "" } else { "首次运行会自动创建" }));
    if data_dir.exists() {
        let probe = data_dir.join(".diagnose_probe");
        match fs::write(&probe, b"ok") {
            Ok(_) => {
                let _ = fs::remove_file(&probe);
                checks.push(item("host.writable", "数据目录可写", "ok", "", ""));
            }
            Err(e) => checks.push(item(
                "host.writable", "数据目录可写", "fail",
                &format!("{}：{e}", data_dir.display()),
                "检查该目录权限，或在系统设置里授予 App 文件访问权限",
            )),
        }
    }

    let n_fail = checks.iter().filter(|c| c["level"] == "fail").count();
    let n_warn = checks.iter().filter(|c| c["level"] == "warn").count();
    let (verdict, summary) = if n_fail > 0 {
        ("fail", format!("发现 {n_fail} 个严重问题，{n_warn} 个提醒"))
    } else if n_warn > 0 {
        ("warn", format!("没有严重问题，{n_warn} 个提醒"))
    } else {
        ("ok", "宿主环境正常".to_string())
    };

    Ok(serde_json::json!({
        "ok": true, "verdict": verdict, "summary": summary, "checks": checks,
    }).to_string())
}

#[tauri::command]
async fn run_cli(args: Vec<String>) -> Result<String, String> {
    // Subcommand allowlist (first flag in argv).  Read-only + the registered
    // stage-5 write commands the management console actually wires up.
    const ALLOWED: &[&str] = &[
        "--management",
        "--version",
        // 端点连通性独立出口（v0.24.0）：审计只判配置，端口通断由这条命令单独检查。
        // 不登记进来的话，前端「检查端点连通性」按钮会直接撞上安全边界。
        "--endpoint-status",
        "--list-endpoints",
        "--list-mcp-inventory",
        "--list-profiles",
        "--list-skill-states",
        "--add-endpoint",
        "--remove-endpoint",
        "--update-endpoint",
        "--test-endpoint",
        "--attach-endpoints",
        // MCP 端点凭据（v0.31.5）：把 token 存进端点声明的来源（钥匙串 / 文件）
        // 并报告状态。不碰 trunk config.yaml 与端点库里的明文，只写系统钥匙串
        // （用户显式点「存入」才执行）或用户声明的 0600 凭据文件；--endpoint-auth-*
        // 是上面那几个命令的配套参数（独立 flag），一并登记。
        "--auth-secret-status",
        "--set-auth-secret",
        "--check-credential",
        "--endpoint-auth-mode",
        "--endpoint-auth-env",
        "--endpoint-auth-keychain",
        "--endpoint-auth-keychain-account",
        "--endpoint-auth-file",
        "--endpoint-auth-token",
        "--add-client",
        "--add-defaults",
        "--remove-client",
        "--update-client",
        "--set-unified-dir",
        "--fix-skills",
        "--fix-mcp",
        "--enable-skill",
        "--disable-skill",
        "--audit-skill-states",
        "--migrate-skill-links",
        "--mcp",
        "--remove-legacy-mcp",
        // Git 技能源（2026-11-07）：登记 / 检查 / 拉取 / 推送 / 发现。
        // 都只操作本机 git 工作区，不接受任意路径写入以外的 shell 能力。
        "--list-git-sources",
        "--add-git-source",
        "--remove-git-source",
        "--set-primary-git-source",
        "--git-source-id",
        "--git-source-label",
        "--commit-git-sources",
        "--git-commit-message",
        "--check-git-sources",
        "--pull-git-sources",
        "--push-git-sources",
        "--git-merge",
        "--git-discover",
        // 变更检测（B 阶段）：产出持久化快照并与上次对比（只读不探活）。
        "--snapshot",
        // 后台巡检设置（D 阶段）：读写 config.yaml 的 settings 段。
        "--set-setting",
        "--get-setting",
        // 设置活动 endpoint profile / 自动发现开关（PRD §10 #1）。
        // 写命令但不是重定向（不改变 config 文件路径），不进 DENIED_FLAG_PREFIXES。
        "--set-active-profile",
        "--set-auto-discover",
        // 配置导入/导出（v0.30.0 #3）：导出目标 / 导入源由用户在 GUI 输入，
        // 值是导出 JSON 路径（或 icloud 别名），不改变引擎的 config 指向，
        // 与 --set-active-profile 同理不属重定向参数。
        "--export-config",
        "--import-config",
        "--skip-discovered",
        // 变更忽略清单（E 阶段）：列出 / 忽略 / 取消忽略 / 清理。
        "--list-ignored",
        "--ignore-change",
        "--unignore-change",
        "--prune-ignored",
        "--cleanup-config",
        // 阶段五增量：MCP 条目删除 / 批量清理 / 配置备份列出与还原。
        "--remove-mcp-entry",
        "--remove-mcp-class",
        "--list-config-backups",
        "--restore-config-backup",
        // 六维度评审整改：skill 备份 / 导出 / 重命名 / 删除。
        "--backup-skill",
        "--export-skill",
        "--rename-skill",
        "--delete-skill",
        // 登记残留清理（v0.37.1）：只删 lock 里「统一库已无目录」的条目，
        // 改前备份整份登记表；写命令但不改变引擎的 config 指向，不属重定向。
        "--uninstall-skill",
        "--prune-skill-lock",
        // 自动接管统一目录为 Git 源（v0.37.2）：只在登记表为空时写一次，
        // 统一目录本身就是 git 工作区才接受；不改 config 指向，非重定向。
        "--adopt-git-source",
        // 升级备份维护（v0.37.6）：只读统计 + 内容去重/上限清理。
        "--skill-backup-stats",
        "--prune-skill-backups",
        // 约束文件（v0.37.7）：各客户端的 AGENTS.md / CLAUDE.md 等。
        // 写目标由注册表决定（不接收路径参数），--rules-file 只是读取内容来源。
        "--list-rules",
        "--set-tool-path",
        "--reset-tool-path",
        "--list-tool-paths",
        "--shared-rules-audit",
        "--shared-rules-get",
        "--shared-rules-set",
        "--shared-rules-apply",
        "--shared-rules-toggle",
        "--read-rules",
        "--write-rules",
        "--rules-file",
        "--rules-content",
        "--rules-index",
        // 技能市场（FEAT-9）：只读出口（sources/list/search/check）。
        "--market",
        // 市场源 CRUD（v0.31.0 #4）：读写 data/market_sources.yaml（个人配置，
        // 不碰 trunk config.yaml，非重定向参数）。
        "--list-market-sources",
        "--set-market-source",
        "--remove-market-source",
        // --market check 的缓存刷新开关（只读语义）。
        "--force",
        // GitHub token（v0.31.0）：读写 data/github_token（个人凭据文件，
        // 不碰 trunk config，非重定向参数）。
        "--set-github-token",
        "--get-github-token",
        // 市场的安装与升级：写操作，但确实由 GUI 的确认流程经 run_cli 调用
        // （弹窗二次确认后执行）。此前只登记了 --market，导致这两个从界面
        // 一点就被安全边界拦下；两者是独立 flag，不是 --market 的取值。
        "--market-install",
        "--market-upgrade",
        // GitHub 仓库安装（2026-11-14）：预览只读（npx skills add -l）；
        // --market-skills / --market-agents 是它的取值来源，独立 flag 不是
        // --market 的取值，不登记会从界面一点就被安全边界拦下。
        // --market-preview 只列技能不写盘。
        "--market-featured",
        "--market-preview",
        "--market-skills",
        "--market-agents",
        // 技能来源视图（2026-11-15）：只读，读 npx skills 的 lock 做投影。
        "--skill-provenance",
        // 技能回滚（v0.31.0 #4 后半）：只读列出备份 / 写回滚。
        // --skill-rollback 写 data/skill_backups + 技能目录，不碰 trunk config。
        "--list-skill-backups",
        "--skill-rollback",
        "--rollback-to",
        // WebDAV 远程同步（v0.31.1 #3 后半）：写 data/webdav_config.yaml 与
        // data/webdav_credential（个人凭据文件），同步的是个人配置层，
        // 不碰 trunk config.yaml。
        "--set-webdav-url",
        "--set-webdav-credential",
        "--webdav-status",
        "--sync-webdav-push",
        "--sync-webdav-pull",
        // 技能使用统计（FEAT-10）：只读，解析客户端会话日志，不写盘。
        "--skill-usage",
        // 技能整理建议（FEAT-11）：只读判据，不删、不改、不移动任何技能目录。
        "--merge-advice",
        // 使用统计 + 整理建议的组合出口：两者共用同一份会话日志汇总，
        // 合成一次扫描（只读，能力不超出上面两条之和）。
        "--skill-insight",
        // 整理建议的执行（FEAT-12）：写操作。把归并方备份后移入 _trash/，
        // 与 --delete-skill 同一条可恢复路径；执行前会重算判据拒绝过期建议。
        "--merge-skills",
        // DSH 插件清单（v0.31.4）：只读出口，扫 ~/.dsh/profiles 下的
        // package.json / cordis.patch.yml。不写任何 DSH 文件、不跑 pnpm，
        // patch 层的 config 值（含明文 apiKey）一律不回显。
        "--dsh-plugins",
        "--click-log",
        "--click-log-summary",
        "--list-languages",
        "--locale-template",
        "--locale-import",
        "--locale-code",
        "--overwrite",
        "--locale-bundle",
        "--set-language",
        "--mcp-market",
        "--mcp-market-install",
        "--endpoint-arg",
        "--dsh-market",
        "--dsh-plugin-install",
        "--dsh-plugin-uninstall",
        "--ai-status",
        "--ai-set",
        "--ai-base-url",
        "--ai-api-key",
        "--ai-model",
        "--ai-enable",
        "--ai-disable",
        "--ai-models",
        "--ai-test",
        "--ai-advise",
        "--ai-organize",
        "--ai-feedback",
        "--ai-vote",
        "--ai-inv-json",
        "--ai-images",
        "--ai-stream-file",
        "--ai-confirm-tool",
        "--ai-turn-extra",
        "--ai-tools",
        "--clone-git-source",
        "--update",
        "--ai-history-clear",
        "--ai-prefs",
        "--ai-prefs-reset",
        "--ai-inventory",
        // 模型容量规格（2026-12-08）：设置页切换模型时预览规格 + 探测上限。
        // `--ai-spec-for` 是 `--ai-model-spec` 的取值参数，两者都要登记，
        // 否则从界面一点就被安全边界拦下。
        "--ai-model-spec",
        "--ai-spec-for",
        "--ai-probe-model",
        // 诊断（2026-12-08）：只读，不改任何文件、不消耗 AI token。
        // 必须登记，否则界面上点「开始诊断」会被安全边界拦下。
        "--diagnose",
        "--dsh-profile-delete",
        "--dsh-profile-delete-preview",
        "--confirm-name",
        "--dsh-profile",
        // iCloud 完整备份（2026-11-16，macOS 专属）：写 iCloud Drive 下的备份
        // 目录，不改变引擎的 config 指向；恢复会写 config.yaml 与 data/ 下的
        // 配置（写前各自 .bak- 备份）。--keep 是 --prune-icloud-backups 的
        // 独立取值 flag，不登记会从界面一点就被安全边界拦下。
        "--icloud-backup",
        "--icloud-backup-status",
        "--list-icloud-backups",
        "--restore-icloud-backup",
        "--prune-icloud-backups",
        "--keep",
    ];
    // Reject redirection-class flags outright (they re-point the engine at an
    // arbitrary config/profile file, a privilege escalation vector).
    // P-3: `--active-profile` (redirect the invocation to another profile) is
    // distinct from the future write command `--set-active-profile` (persist a
    // default endpoint into config). The former is denied here; the latter, once
    // implemented, is a non-redirect write flag and is not blocked by this list.
    // 拒绝判据见模块级 `DENIED_FLAG_PREFIXES` / `is_denied_flag`
    // （抽到模块级是为了让 `cargo test` 能直接断言这条不变量）。
    let first_flag = args.iter().find(|a| a.starts_with("--")).cloned();
    if let Some(flag) = first_flag {
        // allow --flag=value form by checking the bare flag
        let bare = flag.split('=').next().unwrap_or(flag.as_str());
        if is_denied_flag(bare) {
            return Err(format!("run_cli: 被拒绝的参数 {bare}（安全边界）"));
        }
        if !ALLOWED.contains(&bare) {
            return Err(format!("run_cli: 子命令 {bare} 不在白名单内（安全边界）"));
        }
    }
    // 扫描整个 argv：拒绝列表中的标志不得出现在任何位置，`--flag=value`
    // 形式同样按裸标志比对。
    for a in &args {
        let bare = a.split('=').next().unwrap_or(a);
        if is_denied_flag(bare) {
            return Err(format!("run_cli: 被拒绝的参数 {bare}（安全边界）"));
        }
    }

    // 扫描类子命令由 shell 挂上进度文件（路径固定，webview 不可指定），
    // 并先清掉上次的残留，免得对话框一打开就显示上一个任务的 100%。
    let mut argv: Vec<String> = args.clone();
    // 需要进度文件的命令（2026-12-09）。
    //
    // ## 为什么要加 --market-install / --market-upgrade
    // 一次安装/升级有三段真实动作（备份 → 跑 npx → 校验），全程几十秒。
    // 不挂进度文件的话，弹窗只能显示一行「正在执行…」—— 用户看不出
    // 是在推进还是卡住。挂上后前端能逐阶段显示。
    //
    // 注释里刻意写「扫描类」而不是「所有命令」：只有真正会写进度文件的
    // 命令才该挂，否则前端轮询会读到上一次的残留。
    let is_scan = argv.iter().any(|a| {
        a == "--skill-usage" || a == "--merge-advice" || a == "--skill-insight"
            || a == "--market-install" || a == "--market-upgrade"
    });
    // 路径**无条件**使用 shell 自己的；刻意不再有「调用方已给就不覆盖」的分支
    // —— 那个分支正是原先的漏洞。
    if is_scan {
        let _ = std::fs::remove_file(progress_file_path());
        argv.push("--progress-file".to_string());
        argv.push(progress_file_path().to_string_lossy().into_owned());
    }

    // AI 流式增量（2026-12-10）：与进度文件同思路，但只给会产文字的命令挂。
    //
    // 为什么必须清理上一次的残留：前端从 offset 0 开始读，若旧文件还在，
    // 会先把上一次的回复整段重放一遍，用户看到「上一条又出现了一次」。
    let wants_stream = argv.iter().any(|a| {
        a == "--ai-feedback" || a == "--ai-advise" || a == "--ai-organize"
    });
    if wants_stream {
        let _ = std::fs::remove_file(ai_stream_path());
        argv.push("--ai-stream-file".to_string());
        argv.push(ai_stream_path().to_string_lossy().into_owned());
    }

    // Route the blocking subprocess spawn onto the async blocking pool so the
    // webview main thread stays responsive while the CLI scans / probes.
    tauri::async_runtime::spawn_blocking(move || {
        let (code, stdout, stderr, cancelled) = spawn_cancellable(&argv)?;
        let code = code.unwrap_or(-1);
        // Bound stderr to avoid flooding the IPC channel with a full traceback.
        let stderr_bounded = if stderr.len() > 2000 { stderr.chars().take(2000).collect::<String>() } else { stderr };
        Ok(serde_json::json!({
            "code": code,
            "stdout": stdout,
            "stderr": stderr_bounded,
            "cancelled": cancelled,
        })
        .to_string())
    })
    .await
    .map_err(|e| format!("CLI 任务失败: {e}"))?
}

/// Open an external http(s) URL in the system default browser.
///
/// Whitelisted to http(s) only so the passthrough cannot be co-opted to launch
/// arbitrary schemes/files from a compromised page.  Platform dispatcher:
/// macOS `open`, Windows `cmd /C start`, Linux `xdg-open`.
///
/// D-4/B-5 hardening: beyond the scheme prefix, we reject any URL containing a
/// Windows ``cmd.exe`` metacharacter (``& | < > ^ " ``` etc.) so a crafted URL
/// such as ``https://x&calc.exe`` cannot be parsed by ``cmd /C start`` into an
/// extra command.  The URL is additionally double-quoted on the Windows branch.
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("open_url: 仅允许 http(s) 链接".to_string());
    }
    // Reject shell metacharacters that carry meaning for the Windows `cmd /C
    // start` dispatcher (defense in depth; the webview is the only caller).
    // S4：只列元字符是不够的 —— 原黑名单漏了 \r \n % !：
    //   · cmd.exe 把换行当命令分隔符，"https://x/a\ncalc.exe" 能通过旧的 scheme 校验；
    //   · % 触发环境变量展开、! 触发延迟展开（delayed expansion）。
    // 用 char::is_control() 一并覆盖 \n \r \t 与 DEL 等控制字符。
    if url.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '&' | '|' | '<' | '>' | '^' | '"' | '\'' | '`' | '$' | '(' | ')' | ';' | '%' | '!'
            )
    }) {
        return Err("open_url: URL 含非法字符（命令注入防护）".to_string());
    }
    // 命令名与参数都是普通字符串，所有平台均可编译，用 cfg! 运行时分支即可。
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "windows") {
        ("cmd", vec!["/C", "start", "", "\"", url.as_str(), "\""])
    } else if cfg!(target_os = "macos") {
        ("open", vec![url.as_str()])
    } else {
        ("xdg-open", vec![url.as_str()])
    };
    std::process::Command::new(program)
        .args(args)
        .spawn()
        .map_err(|e| format!("打开链接失败: {e}"))?;
    Ok(())
}

/// 在访达（或系统文件管理器）里打开一个**已存在的本地路径**。
///
/// ## 为什么不复用 `open_url`
///
/// `open_url` 刻意只允许 http(s)：它是「把网页交给系统浏览器」的通道，
/// 放宽成任意路径等于把 `open` 命令的完整能力暴露给 webview，
/// 一次 DOM 注入就能启动任意应用。
///
/// 但「打开技能目录」是真实需求（用户要能直接跳过去看目录内容）。
/// 因此单开一个**能力更窄**的命令：
///
/// | 约束 | 说明 |
/// |---|---|
/// | 必须存在 | `canonicalize` 失败即拒绝，不打开不存在的路径 |
/// | 必须是目录或文件 | 不接受 scheme / URL |
/// | 不跟随符号链接链到任意位置 | 用 canonicalize 后的真实路径 |
/// | 只交给平台「显示」入口 | macOS `open -R`（在访达里选中），Linux `xdg-open <父目录>` |
///
/// 关键差异：**不做 `open <path>` 直接执行**。macOS 上 `open` 对 `.app` 会
/// 启动应用、对可执行文件会运行它；`open -R` 只是「在访达里显示」，
/// 不执行任何东西。这是本命令比 `open_url` 更窄的核心原因。
#[tauri::command]
fn reveal_path(path: String) -> Result<(), String> {
    let raw = path.trim();
    if raw.is_empty() {
        return Err("reveal_path: 路径为空".to_string());
    }
    if raw.len() > 4096 {
        return Err("reveal_path: 路径过长".to_string());
    }
    // 控制字符一律拒绝（换行会被 cmd.exe 当命令分隔符）
    if raw.chars().any(|c| c.is_control()) {
        return Err("reveal_path: 路径含控制字符".to_string());
    }
    // 必须是绝对路径：相对路径会以进程 cwd 解析，结果不可预期
    let p = std::path::Path::new(raw);
    if !p.is_absolute() {
        return Err("reveal_path: 只接受绝对路径".to_string());
    }
    // 必须真实存在（canonicalize 顺带解析符号链接，避免指向不存在的位置）
    let real = p
        .canonicalize()
        .map_err(|_| format!("reveal_path: 路径不存在：{raw}"))?;

    let (program, args): (&str, Vec<String>) = if cfg!(target_os = "macos") {
        // -R = 在访达里「显示」而不执行。这是与裸 open 的关键区别。
        ("open", vec!["-R".to_string(), real.display().to_string()])
    } else if cfg!(target_os = "windows") {
        ("explorer", vec![real.display().to_string()])
    } else {
        // 非 macOS 没有「显示」语义，退化为打开父目录（仍不执行目标本身）
        let parent = real.parent().unwrap_or(&real).display().to_string();
        ("xdg-open", vec![parent])
    };
    std::process::Command::new(program)
        .args(&args)
        .spawn()
        .map_err(|e| format!("打开失败: {e}"))?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 进程生命周期日志：必须在最早期调用，否则「启动即崩」会无痕迹。
    // 详见 process_log.rs 模块注释（为什么需要它、落盘位置、写失败静默）。
    process_log::init("run_begin");

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            run_audit,
            run_cli,
            diagnose_env,
            cancel_cli,
            read_scan_progress,
            read_ai_stream,
            open_url,
            reveal_path,
            home_dir,
            show_main_window
        ])
        // P2-12：开发态直读磁盘上的 dashboard.html。
        //
        // 生产构建把 gui/ 整个嵌入二进制（tauri.conf.json 的 frontendDist），
        // 因此改一行 HTML 都要 cargo build + 重装。设置环境变量 SMS_GUI_DEV 后，
        // 启动时把主窗口导航到源树里的 gui/dashboard.html：改完只需刷新（Cmd+R）。
        // 不设该变量则完全走原有嵌入资源路径，生产行为不变。
        //
        // v0.51.0 修复（issue #26）：原先直接导航到 `file://`，该方案的 Origin 是
        // `null`，Tauri 2 的 IPC 校验要求 Origin 为合法 URL，于是开发态下所有
        // `invoke` 全被拒绝（界面报「Origin header is not a valid URL」），
        // 变成「能看见页面、看不见数据」。现改为起一个只回环、随机端口的只读
        // 静态服务，导航到 `http://127.0.0.1:<port>/dashboard.html`，Origin 合法，
        // IPC 恢复正常。细节与安全边界见 dev_server.rs。
        //
        // v0.51.0（P1，CSP 收紧）：开发态改读 **gui/dist**（构建产物）而不是
        // gui/（源文件）。原因：源文件是单文件内联 `<script>`，而 dist 已由
        // scripts/build_gui.py 拆成 dashboard.html + app.js 外链。CSP 去掉
        // `script-src 'unsafe-inline'` 后，只有 dist 能在严格 CSP 下运行——
        // 让开发态与生产态加载同一形态的产物，才不会出现「开发能跑、生产白屏」
        // 或反过来。dist 缺失时不静默回落源文件（那会在去掉 unsafe-inline 后
        // 白屏且难定位），而是打印可执行的修复命令并回退到嵌入资源。
        .setup(|app| {
            if std::env::var_os("SMS_GUI_DEV").is_some() {
                match app.get_webview_window("main") {
                    Some(window) => {
                        // CARGO_MANIFEST_DIR 是编译期常量，指向 src-tauri/；
                        // 其同级即仓库根的 gui/，dist 在其下。
                        let gui_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../gui/dist");
                        if !gui_dir.join("dashboard.html").exists() {
                            eprintln!(
                                "[SMS_GUI_DEV] 找不到 {}，请先运行：\
                                 python3 scripts/build_gui.py",
                                gui_dir.join("dashboard.html").display()
                            );
                            return Ok(());
                        }
                        match dev_server::start(gui_dir) {
                            Ok(server) => {
                                let url = server.url();
                                eprintln!(
                                    "[SMS_GUI_DEV] 开发态静态服务已启动：{}（根目录 {}）",
                                    url,
                                    server.root.display()
                                );
                                match tauri::Url::parse(&url) {
                                    Ok(parsed) => {
                                        if let Err(e) = window.navigate(parsed) {
                                            eprintln!(
                                                "[SMS_GUI_DEV] 导航失败，回退嵌入资源：{e}"
                                            );
                                        }
                                    }
                                    Err(e) => eprintln!(
                                        "[SMS_GUI_DEV] 地址无法解析，回退嵌入资源：{e}"
                                    ),
                                }
                            }
                            Err(e) => eprintln!(
                                "[SMS_GUI_DEV] 静态服务启动失败，回退嵌入资源：{e}"
                            ),
                        }
                    }
                    None => eprintln!("[SMS_GUI_DEV] 未找到 label=main 的窗口"),
                }
            }
            // ---- popover 简易弹框窗口（Phase E：托盘左键点击弹出变更摘要）----
            // 独立小窗口，无边框，加载 popover.html；默认隐藏，托盘左键点击时显示。
            // 设 SMS_POPOVER_DEV=1 则启动即显示，便于在无法模拟点击的环境里验证渲染。
            let popover_dev_visible = std::env::var_os("SMS_POPOVER_DEV").is_some();
            let _popover = tauri::WebviewWindowBuilder::new(
                app,
                "popover",
                tauri::WebviewUrl::App("popover.html".into()),
            )
            .title("")
            // 初始给一个与内容相称的高度（fitWindow 会再按实际内容微调）；
            // transparent 让圆角外的区域真正透明，否则会露出窗口白底。
            .inner_size(300.0, 300.0)
            .decorations(false)
            .resizable(false)
            .transparent(true)
            .visible(popover_dev_visible)
            .skip_taskbar(true)
            .always_on_top(true)
            .shadow(false)
            .build()?;

            if popover_dev_visible {
                if let Some(popover) = app.get_webview_window("popover") {
                    position_popover(&popover, None);
                }
            }

            // ---- 托盘常驻（Phase C）----
            // 左键点击弹出 popover 简易弹框；右键弹出菜单。
            // 关闭窗口只隐藏不退出（见 on_window_event），退出走菜单或 Cmd+Q。
            //
            // 菜单结构：主操作 → 分隔 → 巡检开关（可勾选，勾选态即真实状态）
            // → 分隔 → 检查变更 → 分隔 → 退出。
            // 「后台巡检」用 CheckMenuItem 而不是普通项：菜单一打开就能看出
            // 当前是开是关，不必点一下才知道（原来的「切换后台巡检」是动作式，
            // 无法显示状态）。勾选态在每次弹出前按 CLI 实际值同步。
            let patrol_item = CheckMenuItem::with_id(
                app,
                "toggle-patrol",
                "后台巡检",
                true,
                patrol_enabled_now(),
                None::<&str>,
            )?;
            let menu = Menu::with_items(app, &[
                &MenuItem::with_id(app, "show", "打开主面板", true, None::<&str>)?,
                &PredefinedMenuItem::separator(app)?,
                &patrol_item,
                &MenuItem::with_id(app, "snapshot", "检查变更", true, None::<&str>)?,
                &PredefinedMenuItem::separator(app)?,
                &MenuItem::with_id(app, "quit", "退出 Skill MCP Studio", true, None::<&str>)?,
            ])?;

            // 勾选态需在三处同步：菜单点击后、托盘弹出前、后台线程每轮。
            // CheckMenuItem 内部是 Arc，克隆只是共享同一实例。
            let patrol_for_menu = patrol_item.clone();
            let patrol_for_tray = patrol_item.clone();
            let patrol_for_thread = patrol_item.clone();

            let _tray = TrayIconBuilder::with_id("main")
                // 初始为 Idle 态：单色模板图，由系统按菜单栏明暗自适应。
                // 巡检发现变更后会切到带红点的非模板告警图（见 apply_tray_state）。
                .icon(tray_icon(TrayState::Idle))
                .icon_as_template(true)
                .tooltip("Skill MCP Studio")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| {
                    match event.id.as_ref() {
                        "show" => {
                            if let Some(window) = app.get_webview_window("main") {
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                        "toggle-patrol" => {
                            let new_val = if patrol_enabled_now() { "false" } else { "true" };
                            let set_args = vec![
                                "--set-setting".to_string(),
                                format!("patrol_enabled={}", new_val),
                            ];
                            let _ = spawn(&set_args);
                            // 回读，勾选态以 CLI 实际落盘结果为准
                            let _ = patrol_for_menu.set_checked(patrol_enabled_now());
                        }
                        "snapshot" => {
                            // 与弹框同一动作：跑一次快照对比并让弹框显示结果
                            let snap_args = vec![
                                "--snapshot".to_string(),
                                "--format".to_string(),
                                "json".to_string(),
                            ];
                            let _ = spawn(&snap_args);
                            if let Some(popover) = app.get_webview_window("popover") {
                                // 菜单触发时没有图标坐标，退回右上角
                                position_popover(&popover, None);
                                mark_popover_shown();
                                let _ = popover.show();
                                let _ = popover.set_focus();
                                let _ = popover
                                    .eval("window.__reloadPopover && window.__reloadPopover()");
                            }
                        }
                        "quit" => {
                            app.exit(0);
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(move |tray, event| {
                    let app = tray.app_handle();
                    match event {
                        // 右键弹出菜单前同步勾选态，避免显示过期状态
                        TrayIconEvent::Click {
                            button: MouseButton::Right,
                            button_state: MouseButtonState::Up,
                            ..
                        } => {
                            let _ = patrol_for_tray.set_checked(patrol_enabled_now());
                        }
                        // 左键点击托盘 → 显示 popover 简易弹框（不是主窗口）
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            rect,
                            ..
                        } => {
                            if let Some(popover) = app.get_webview_window("popover") {
                                if popover.is_visible().unwrap_or(false) {
                                    let _ = popover.hide();
                                } else {
                                    // 贴合托盘：用事件里的图标矩形做锚点，
                                    // 水平居中于图标、垂直贴菜单栏下方。
                                    // 此前写死「屏幕右上角」，在图标不靠右时
                                    // 会明显偏离（实测偏到 x=1612 而图标在 719）。
                                    position_popover(&popover, Some(&rect));
                                    mark_popover_shown();
                                    let _ = popover.show();
                                    let _ = popover.set_focus();
                                    let _ = popover.eval(
                                        "window.__reloadPopover && window.__reloadPopover()",
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                })
                .build(app)?;

            // ---- 后台巡检（Phase D）----
            // 独立线程每隔 60 秒检查一次：读取 patrol_enabled，若启用则运行 --snapshot，
            // 检测到变更时更新托盘 tooltip 提示用户。
            // 同时把菜单勾选态同步为 CLI 实际值——这样即使用户在命令行改过
            // patrol_enabled，菜单最多 60 秒后也会显示正确状态。
            let patrol_handle = app.handle().clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    // 1. 检查 patrol_enabled
                    let enabled = patrol_enabled_now();
                    let _ = patrol_for_thread.set_checked(enabled);
                    if !enabled {
                        continue;
                    }
                    // 2. 先切到「巡检中」再跑命令：--snapshot 约 1~2 秒，
                    // 这段窗口里用户能从 tooltip 看出它在工作，而不是
                    // 「点了没反应」。结束时会按结果切回 Idle/Alert。
                    if let Some(tray) = patrol_handle.tray_by_id("main") {
                        apply_tray_state(&tray, TrayState::Scanning, false);
                    }
                    let snap_args = vec![
                        "--snapshot".to_string(),
                        "--format".to_string(),
                        "json".to_string(),
                    ];
                    match spawn(&snap_args) {
                        Ok((_, stdout, _)) => {
                            // 解析失败时保持上一次的提示不变，而不是当成「无变更」
                            // 把状态误清掉（CLI 升级/输出异常时更安全）。
                            let has_changes = match snapshot_has_changes(&stdout) {
                                Some(v) => v,
                                None => {
                                    // 读不懂输出时不能停在「正在巡检」，
                                    // 复位成无变更态，下一轮再试。
                                    if let Some(tray) = patrol_handle.tray_by_id("main") {
                                        apply_tray_state(&tray, TrayState::Idle, false);
                                    }
                                    continue;
                                }
                            };
                            if let Some(tray) = patrol_handle.tray_by_id("main") {
                                // 三态：有变更 → 带红点角标（按主题选字形）；
                                // 无变更 → 回到单色模板图。
                                let state = if has_changes {
                                    alert_state_for_app(&patrol_handle)
                                } else {
                                    TrayState::Idle
                                };
                                apply_tray_state(&tray, state, has_changes);
                            }
                            // 检测到变更时发系统通知（Phase E）
                            if has_changes {
                                use tauri_plugin_notification::NotificationExt;
                                let _ = patrol_handle
                                    .notification()
                                    .builder()
                                    .title("Skill MCP Studio")
                                    .body("检测到配置变更，点击查看详情")
                                    .show();
                            }
                        }
                        Err(_) => {
                            // 命令起不来时同样复位，避免卡在「正在巡检」
                            if let Some(tray) = patrol_handle.tray_by_id("main") {
                                apply_tray_state(&tray, TrayState::Idle, false);
                            }
                            continue;
                        }
                    }
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    // 单窗口常驻：Cmd+W / 红色关闭钮只隐藏窗口，不退出应用；
                    // Cmd+Q 走 ExitRequested 置位 EXITING 后放行真正的窗口关闭。
                    if !EXITING.load(Ordering::SeqCst) {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
                WindowEvent::Focused(false) => {
                    // 失焦即收起 popover —— 与 macOS 原生弹框一致（控制中心、
                    // 输入法候选框都是点外部就关）。此前没有这段，弹框只能靠
                    // 再次点托盘图标或按 Esc 关闭，点桌面其它地方它一直悬着。
                    //
                    // 只对 popover 生效：主窗口是常驻控制台，失焦不该被收起。
                    if window.label() == "popover" {
                        let within_grace = POPOVER_SHOWN_AT
                            .lock()
                            .ok()
                            .and_then(|guard| *guard)
                            .map(|t| t.elapsed() < POPOVER_FOCUS_GRACE)
                            .unwrap_or(false);
                        if !within_grace {
                            let _ = window.hide();
                        }
                    }
                }
                _ => {}
            }
        })
        .build(tauri::generate_context!())
        .expect("error while running tauri application");

    app.run(|app_handle, event| match event {
        RunEvent::ExitRequested { code, .. } => {
            EXITING.store(true, Ordering::SeqCst);
            process_log::mark_exit_requested(code);
        }
        // 点 Dock 图标时重新显示被隐藏的窗口（macOS 常驻工具惯例）。
        // `RunEvent::Reopen` 仅存在于 macOS target；Windows/Linux 上无此变体，
        // 需条件编译，否则跨平台构建报 `no variant named Reopen`（E0599）。
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            if let Some(window) = app_handle.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
        _ => {}
    });

    // 走到这里说明事件循环已结束（正常结束或被要求退出）。
    // 若此前没记到 ExitRequested，标记为「非预期退出」—— 那正是要排查的形态。
    process_log::mark_unexpected("after_run_loop");
}

/// 被拒绝的 CLI 标志前缀（`run_cli` 的安全边界）。
///
/// 用**前缀**而非精确比较：`scan.py` 的 argparse 允许前缀缩写（`--prof` 会被
/// 解析成 `--profile`），且 `--flag=value` 形式按裸标志比对。
///
/// `--progress-file` 也在列：它是「往任意路径原子写 JSON」的写原语，路径只能由
/// `run_cli` 自己追加，webview 不得指定 —— 否则一次 DOM 注入即可覆写任意可写文件。
const DENIED_FLAG_PREFIXES: &[&str] = &[
    "--config",        // --config / --config-paths：重定向到任意配置文件
    "--prof",          // --profile / --prof
    "--active-prof",   // --active-profile / --active-prof
    "--progress-file", // 进度文件路径：只允许 shell 追加
];

/// `run_cli` 安全边界的纯函数部分 —— 抽到模块级是为了让 `cargo test` 能直接
/// 断言这条不变量（此前内嵌在命令函数里，测试碰不到，回归时无人可查）。
fn is_denied_flag(bare: &str) -> bool {
    DENIED_FLAG_PREFIXES.iter().any(|p| bare.starts_with(p))
}

#[cfg(test)]
mod tests {
    // T-3: 为 spawn 路径解析与 open_url 注入校验补 Rust 单元测试。仅覆盖纯函数
    // 与「在任何子进程 spawn 之前就返回」的拒绝分支，确保 `cargo test` 无副作用
    // 且跨平台确定。
    use super::*;

    // S1/S3 回归：run_cli 的安全边界必须拦住「重定向类」与「路径写入类」参数。
    // 这些断言把不变量钉在测试里 —— 此前它内嵌在命令函数内，回归时无人可查，
    // 于是 `--progress-file` 长期不在拒绝列表里而没人发现。
    #[test]
    fn run_cli_denies_path_writing_and_redirect_flags() {
        // 路径写入原语：webview 指定进度文件路径 = 往任意路径原子写 JSON。
        assert!(is_denied_flag("--progress-file"), "--progress-file 必须被拒绝");
        // argparse 前缀缩写：`--prof` 会被解析成 `--profile`（精确比较挡不住）。
        assert!(is_denied_flag("--prof"), "--prof（--profile 的缩写）必须被拒绝");
        assert!(is_denied_flag("--profile"), "--profile 必须被拒绝");
        assert!(is_denied_flag("--config"), "--config 必须被拒绝");
        assert!(is_denied_flag("--config-paths"), "--config-paths 必须被拒绝");
        assert!(is_denied_flag("--active-profile"), "--active-profile 必须被拒绝");
    }

    #[test]
    fn run_cli_deny_list_covers_progress_file_explicitly() {
        // 反向断言：若有人删掉 `--progress-file`，这条会失败。
        assert!(
            DENIED_FLAG_PREFIXES.contains(&"--progress-file"),
            "DENIED_FLAG_PREFIXES 必须显式包含 --progress-file"
        );
    }

    #[test]
    fn run_cli_allowlist_is_not_accidentally_denied() {
        // 拒绝判据用前缀匹配，必须确认没有误伤任何白名单标志。
        const ALLOWED: &[&str] = &[
            "--management", "--version", "--list-endpoints", "--skill-usage",
            "--merge-advice", "--skill-insight", "--merge-skills", "--delete-skill",
            "--market", "--market-install", "--market-upgrade",
            "--market-preview", "--market-skills", "--market-agents",
            "--skill-provenance",
        ];
        for a in ALLOWED {
            assert!(!is_denied_flag(a), "白名单标志 {a} 被误判为拒绝项");
        }
    }

    #[test]
    fn cli_candidates_are_non_empty_and_start_with_path_name() {
        let candidates = cli_candidates();
        assert!(!candidates.is_empty(), "CLI 候选序列不应为空");
        assert_eq!(
            candidates[0].as_str(),
            "skill-mcp-studio",
            "首个候选必须是 PATH 裸名"
        );
    }

    #[test]
    fn open_url_rejects_non_http_schemes() {
        assert!(open_url("ftp://example.com".to_string()).is_err());
        assert!(open_url("file:///etc/passwd".to_string()).is_err());
        assert!(open_url("javascript:alert(1)".to_string()).is_err());
        assert!(open_url("data:text/html,bad".to_string()).is_err());
    }

    // S4 回归：换行与控制字符同样必须被拒（cmd.exe 把换行当命令分隔符）。
    #[test]
    fn open_url_rejects_control_chars_and_percent() {
        for bad in [
            "https://x.com/a\ncalc.exe",
            "https://x.com/a\r\ncalc.exe",
            "https://x.com/%PATH%",
            "https://x.com/a!b",
            "https://x.com/a\tb",
        ] {
            assert!(
                open_url(bad.to_string()).is_err(),
                "应拒绝含控制字符或 %/! 的 URL: {bad:?}"
            );
        }
    }

    #[test]
    fn open_url_rejects_shell_metacharacters() {
        for bad in [
            "https://x.com/a&calc.exe",
            "https://x.com/a|b",
            "https://x.com/a;rm",
            "https://x.com/a\"b",
            "https://x.com/a'b",
        ] {
            assert!(
                open_url(bad.to_string()).is_err(),
                "带注入风险的 URL 应被拒绝: {bad}"
            );
        }
    }

    // 回归：巡检判据必须走结构化字段，不能把中文文案当协议。
    // 此前是 `stdout.contains("检测到变更")`——CLI 换个措辞（例如「发现变更」）
    // 巡检就静默失效，且不会有任何报错。
    #[test]
    fn snapshot_has_changes_reads_structured_field() {
        assert_eq!(
            snapshot_has_changes(r#"{"has_changes": true, "summary": {"skills": 2}}"#),
            Some(true)
        );
        assert_eq!(
            snapshot_has_changes(r#"{"has_changes": false, "summary": {}}"#),
            Some(false)
        );
        // 文案变了但 JSON 契约不变时，判定必须仍然正确
        assert_eq!(
            snapshot_has_changes(
                r#"{"has_changes": true, "note": "CLI 改成了发现变更这个措辞"}"#
            ),
            Some(true)
        );
    }

    #[test]
    fn snapshot_has_changes_returns_none_when_unparsable() {
        // 解析失败必须与「确实无变更」区分开：返回 None 让调用方保持不变
        // 而不是把状态误清成「无变更」。
        assert_eq!(snapshot_has_changes("检测到变更：skills=2"), None);
        assert_eq!(snapshot_has_changes(""), None);
        assert_eq!(snapshot_has_changes("{不合法 JSON"), None);
        // 合法 JSON 但缺字段，同样视为没读懂
        assert_eq!(snapshot_has_changes(r#"{"summary": {}}"#), None);
        // 类型不符（字符串 "true"）也不认
        assert_eq!(snapshot_has_changes(r#"{"has_changes": "true"}"#), None);
    }

    #[test]
    fn scanning_state_uses_template_icon() {
        // Scanning 复用模板图并与 Idle 区分（tooltip 不同），
        // 且必须走模板模式，否则会丢掉菜单栏明暗自适应。
        assert!(TrayState::Scanning != TrayState::Idle);
        assert!(TrayState::Scanning != TrayState::Alert);
        let a = tray_icon(TrayState::Scanning);
        let b = tray_icon(TrayState::Idle);
        assert_eq!(a.width(), b.width(), "Scanning 应复用模板图尺寸");
        assert_eq!(a.height(), b.height());
    }

    #[test]
    fn tray_states_load_and_are_distinguishable() {
        // 三个状态的资源都必须能解码（解码失败会回退到应用图标，也是 32px）
        for state in [TrayState::Idle, TrayState::Alert, TrayState::AlertDark] {
            let img = tray_icon(state);
            assert!(img.width() > 0 && img.height() > 0, "图标尺寸不应为 0");
        }
        // 状态必须互不相等 —— 否则 apply_tray_state 的模板标志判断会失去意义
        assert!(TrayState::Idle != TrayState::Alert);
        assert!(TrayState::Alert != TrayState::AlertDark);
        assert!(TrayState::Idle != TrayState::AlertDark);
    }

    #[test]
    fn json_bool_reads_value_and_tolerates_envelope() {
        // --get-setting --format json 的形态
        assert_eq!(
            json_bool(r#"{"key": "patrol_enabled", "value": true, "set": true}"#, "value"),
            Some(true)
        );
        assert_eq!(
            json_bool(r#"{"key": "patrol_enabled", "value": false, "set": true}"#, "value"),
            Some(false)
        );
        // 键存在但值为 null（未设置）→ None，交由调用方回退
        assert_eq!(
            json_bool(r#"{"key": "x", "value": null, "set": false}"#, "value"),
            None
        );
        // 裸字段形态也要能读
        assert_eq!(json_bool(r#"{"patrol_enabled": true}"#, "patrol_enabled"), Some(true));
        // 文本输出 → None（触发兼容回退）
        assert_eq!(json_bool("  patrol_enabled = True", "patrol_enabled"), None);
    }
}
