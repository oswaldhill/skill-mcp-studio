#!/usr/bin/env python3
"""冷启动冒烟：在「干净 HOME + 全新 WebKit 数据目录」下启动打包后的 App，
断言首屏真的渲染出了版本号。

## 为什么需要（2026-12-14）

本机实测到一个**只在冷启动时出现**的故障：

    页面静态 HTML 正常，但 `renderAll()` 从未执行
    → 页脚停在静态占位 `…`、侧栏计数全 0、概览无统计卡、设置页空白

根因是启动流程在第一个 IPC 调用上永久挂起（`await runCli(["--management"])`
既不 resolve 也不 reject），后面所有渲染都走不到。而 8 秒后由 `setTimeout`
触发的 `--skill-insight` 却正常 —— 典型的时序竞争。

开发机与构建机都不会命中：前者跑 `SMS_GUI_DEV` 开发模式，后者的 WebKit 数据
目录早已预热。只有「新机器首次安装 + 高负载」才必现。本脚本把那台新机器复现
出来：

1. 造一个空 HOME（`~/.local/share/skill-mcp-studio` 不存在 → 等价首次安装）
2. 用这个 HOME 直接启动 .app 二进制（`~/Library/WebKit/<bundle>` 随之全新）
3. 轮询辅助功能树里的页脚，等它从 `…` 变成 `v0.59.5 (build 244)`
4. 超时未变 → 失败，并打印诊断线索

## 判据为什么是页脚版本号

`…` 是 `gui/dashboard.html` 里的**静态占位**，只有 `renderAll()` 真的跑过才会
被替换。它与「CLI 扫到多少数据」无关 —— 干净 HOME 下扫不到任何 IDE 是正常的，
但版本号必须显示。所以这条断言既严格又不误报。

反向验证：在 2026-12-14 修复前运行本脚本，它会失败并报「页脚仍为 …」。
只看到通过不算验证通过。

## 退出码

    0  通过
    1  失败（真故障，发布流程应阻断）
    2  环境不支持（无 GUI / 无辅助功能权限 / 屏幕锁定），发布流程可只告警

## 用法

    python3 scripts/cold_start_check.py
    python3 scripts/cold_start_check.py --app path/to/skill-mcp-studio.app
    python3 scripts/cold_start_check.py --timeout 120 --keep
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_APP = Path("/Applications/skill-mcp-studio.app")
BUNDLE_ID = "io.skillmcp.studio"
PROC_NAME = "skill-mcp-studio"

#: 页脚版本号：`v0.59.5 (build 244)`。整行匹配，避免把别处出现的版本号当成页脚。
VERSION_LINE = re.compile(r"^v\d+\.\d+\.\d+ \(build \d+\)$")

#: 出现即说明 IPC / CSP / JS 有故障（与 tools/app_visual_check.py 保持一致）。
ERROR_MARKERS = [
    "not allowed by ACL",
    "Origin header is not a valid URL",
    "Plugin not found",
    "Traceback",
    "is not defined",
    "操作失败",
]

#: 读一次辅助功能树里的全部可见文本。entire contents 较慢，故轮询间隔不小于 2 秒。
OSA_TEXT = """
tell application "System Events"
  tell process "{proc}"
    set out to ""
    try
      set uis to entire contents of window 1
      repeat with e in uis
        try
          if role of e is "AXStaticText" then
            set v to value of e
            if v is not missing value then set out to out & (v as string) & linefeed
          end if
        end try
      end repeat
    end try
    return out
  end tell
end tell
"""


def _run(cmd: list[str], timeout: int = 60) -> tuple[int, str]:
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
        return p.returncode, (p.stdout or "") + (p.stderr or "")
    except (subprocess.TimeoutExpired, FileNotFoundError) as e:
        return 1, str(e)


def screen_locked() -> bool | None:
    """锁屏时窗口不参与屏幕合成，AX 读不到内容 —— 与「渲染失败」几乎一样，
    是最容易误判的一项（tools/wkwebview_doctor.py 为此付过十几轮代价）。"""
    src = Path("/tmp/_cold_start_cgsession.swift")
    src.write_text(
        "import CoreGraphics\n"
        "if let d = CGSessionCopyCurrentDictionary() as? [String: Any] {\n"
        '  print(d["CGSSessionScreenIsLocked"] ?? "nil")\n'
        "} else { print(\"nil\") }\n",
        encoding="utf-8",
    )
    try:
        code, out = _run(["swift", str(src)], timeout=60)
    finally:
        src.unlink(missing_ok=True)
    if code != 0:
        return None
    val = out.strip()
    if val in ("nil", ""):
        return False
    return val.lower() in ("1", "true", "yes")


def ax_trusted() -> bool:
    """辅助功能权限：没有它 AX 树是空的，会把「没权限」误读成「页面是空的」。"""
    src = Path("/tmp/_cold_start_axcheck.swift")
    src.write_text(
        "import ApplicationServices\n"
        "print(AXIsProcessTrusted() ? \"1\" : \"0\")\n",
        encoding="utf-8",
    )
    try:
        code, out = _run(["swift", str(src)], timeout=60)
    finally:
        src.unlink(missing_ok=True)
    return code == 0 and out.strip() == "1"


def app_pids(app: Path) -> list[int]:
    """按「任何 .app 里的同名主进程」匹配，不只当前 `--app` 路径。

    ## 为什么不能只匹配 --app
    测构建产物（`target/release/bundle/macos/*.app`）时，`/Applications` 里的旧实例
    通常还在运行。只按 `--app` 路径匹配会漏掉它，于是辅助功能读到的是**旧窗口** ——
    测出来的结论完全不可信（旧实例坏、新产物好，会被误判成新产物也坏）。

    系统里只有一个 App 叫 `skill-mcp-studio`，按进程名收口不会误伤。
    """
    code, out = _run(
        ["pgrep", "-f", "skill-mcp-studio.app/Contents/MacOS/" + PROC_NAME]
    )
    if code != 0:
        return []
    return [int(x) for x in out.split() if x.strip().isdigit()]


def quit_running(app: Path) -> None:
    """冷启动必须独占实例：残留实例会让 AX 读到旧窗口，测出来的不是本次启动。"""
    for pid in app_pids(app):
        _run(["kill", "-TERM", str(pid)], timeout=10)
    deadline = time.time() + 10
    while time.time() < deadline and app_pids(app):
        time.sleep(0.3)
    for pid in app_pids(app):
        _run(["kill", "-9", str(pid)], timeout=10)


def read_text(proc: str = PROC_NAME) -> str:
    script = OSA_TEXT.replace("{proc}", proc)
    p = subprocess.run(
        ["osascript", "-e", script], capture_output=True, text=True, timeout=120
    )
    if p.returncode != 0:
        return ""
    return p.stdout or ""


def wait_footer(proc: str, timeout: float, interval: float) -> tuple[bool, str]:
    """轮询直到页脚出现版本号。返回 (是否成功, 最后一次读到的文本)。"""
    deadline = time.time() + timeout
    last = ""
    while time.time() < deadline:
        last = read_text(proc)
        for line in last.splitlines():
            if VERSION_LINE.match(line.strip()):
                return True, last
        time.sleep(interval)
    return False, last


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description="打包 App 的冷启动冒烟检查")
    ap.add_argument("--app", type=Path, default=DEFAULT_APP, help="要检查的 .app 路径")
    ap.add_argument("--timeout", type=float, default=90.0, help="等待页脚版本号的秒数")
    ap.add_argument("--interval", type=float, default=3.0, help="轮询间隔秒数")
    ap.add_argument("--keep", action="store_true", help="保留临时 HOME 与日志便于排查")
    args = ap.parse_args(argv)

    app: Path = args.app
    binary = app / "Contents" / "MacOS" / PROC_NAME
    if not binary.exists():
        print(f"✗ 找不到 App 二进制：{binary}", file=sys.stderr)
        return 2

    # ---- 环境前置：这三项任一不满足，测出来的结论都不可信 ----
    if screen_locked():
        print("✗ 屏幕已锁定：AX 读不到窗口内容，此时检查无意义（先解锁）", file=sys.stderr)
        return 2
    if not ax_trusted():
        print(
            "✗ 缺少「辅助功能」权限：系统设置 → 隐私与安全性 → 辅助功能，"
            "给运行本脚本的终端授权后重试",
            file=sys.stderr,
        )
        return 2

    # ---- 干净 HOME：等价「新机器首次安装」 ----
    tmp_home = Path(tempfile.mkdtemp(prefix="sms-coldstart-"))
    log_path = tmp_home / "app.log"
    print("== 冷启动冒烟 ==")
    print(f"  App      : {app}")
    print(f"  临时 HOME: {tmp_home}")
    print(f"  超时     : {args.timeout:.0f}s")

    running = app_pids(app)
    if running:
        # 冷启动必须独占窗口：残留实例会让 AX 读到旧窗口，测出来的不是本次启动。
        # 这一步会关掉用户手上正在用的 App，所以必须先说出来。
        print(f"  ⚠ 将退出正在运行的实例（pid {running}）：冷启动需要独占窗口")
    quit_running(app)

    env = dict(os.environ)
    env["HOME"] = str(tmp_home)
    # 保留 TMPDIR / PATH：CLI 与 PyInstaller 运行时依赖它们，清掉会引入与产品无关的失败。
    env.pop("SMS_GUI_DEV", None)  # 必须是生产路径（嵌入资源），不是开发静态服务

    with open(log_path, "w", encoding="utf-8") as logf:
        # 不保存返回值：进程在后台跑，由 app_pids() 按命令行匹配管理生命周期。
        subprocess.Popen(
            [str(binary)],
            env=env,
            stdout=logf,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )

    try:
        # 把窗口置前（2026-12-14）
        #
        # ## 为什么必须置前
        # WKWebView 在窗口不可见时会**节流定时器**，而前端的 IPC 超时与重试全靠
        # `setTimeout` 驱动。窗口留在后台时，10 秒的超时要拖到几十秒才触发，
        # 测出来的「一直空着」并不是用户实际会看到的（真实用户启动 App 时窗口在前台）。
        # 实测：未置前时 60 秒仍停在 `…`，置前后十几秒内就渲染出数据。
        for _ in range(3):
            time.sleep(2)
            _run([
                "osascript", "-e",
                f'tell application "System Events" to tell process "{PROC_NAME}" '
                'to set frontmost to true',
            ], timeout=15)

        ok, text = wait_footer(PROC_NAME, args.timeout, args.interval)
        lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
        footer = next((ln for ln in lines if VERSION_LINE.match(ln)), "")

        if ok:
            print(f"  ✓ 页脚版本号已渲染：{footer}")
            bad = [m for m in ERROR_MARKERS if any(m in ln for ln in lines)]
            if bad:
                print(f"✗ 界面出现错误文案：{bad}", file=sys.stderr)
                return 1
            print("  ✓ 未出现错误文案")
            print("== 通过 ==")
            return 0

        # ---- 失败：把定位所需的线索一次给全，避免下一个人重新摸索 ----
        print("✗ 页脚仍停在静态占位（renderAll 未执行）", file=sys.stderr)
        placeholder = [ln for ln in lines if ln == "…"]
        print(f"  读到的静态占位行: {placeholder[:3] or '（未读到，可能窗口未就绪）'}")
        print(f"  读到的文本行数  : {len(lines)}")
        print(f"  前 10 行        : {lines[:10]}")
        print()
        print("  这通常意味着启动流程卡在第一个 IPC 调用上。排查顺序：")
        print("    1) 采样 CLI 子进程：--management 是否出现过")
        print("       pgrep -fl skill-mcp-studio-cli")
        print("    2) 看 App 自身输出：")
        print(f"       {log_path}")
        print("    3) 环境诊断：python3 tools/wkwebview_doctor.py")
        return 1
    finally:
        for pid in app_pids(app):
            _run(["kill", "-TERM", str(pid)], timeout=10)
        time.sleep(0.5)
        for pid in app_pids(app):
            _run(["kill", "-9", str(pid)], timeout=10)
        if args.keep:
            print(f"  已保留临时 HOME：{tmp_home}")
        else:
            shutil.rmtree(tmp_home, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
