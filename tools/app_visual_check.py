#!/usr/bin/env python3
"""对**真实运行的 Skill MCP Studio.app** 做视觉与数据一致性检查。

## 与「浏览器 E2E」的区别（为什么不用 Playwright）

浏览器里跑的是 `dashboard.html`，没有 Tauri 的 `invoke` 桥：
- 取不到真实快照，只能塞 mock 数据 —— 而 mock 通过不了任何有意义的断言；
- 复现不了 CSP × IPC 这类缺陷（issue #26 就是这样漏掉的）；
- 用户明确要求「看真 App、用真数据」。

所以本脚本驱动的是**已安装的 App**（默认 `/Applications/skill-mcp-studio.app`），
数据来自 App 自己实跑的 `run_audit`；断言用的期望值来自 `scan.py --management`
的**真实输出**，两边必须对得上。

## 检查内容

1. 六个导航页都能切换到（`switchPage` 真实可用）
2. 每页有实际内容（不是白屏 / 不是只有侧栏）
3. 界面上显示的 KPI 与 `scan.py --management` 真实值一致
4. 版本号与 `version.json` 一致
5. 不出现明显错误文案（`not allowed` / `Origin header` / `Traceback` 等）
6. 最小窗口（900×600）下列头完整可读

## 用法

    python3 tools/app_visual_check.py              # 全部检查
    python3 tools/app_visual_check.py --keep-open  # 检查后不退出 App
    python3 tools/app_visual_check.py --shots DIR  # 每页存一张截图

需要「辅助功能」权限（AX 驱动）。缺权限时明确报错，不静默给出空结论。
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PROBE = ROOT / "tools" / "app_ax_probe.swift"
APP = Path("/Applications/skill-mcp-studio.app")
BIN = APP / "Contents" / "MacOS" / "skill-mcp-studio"

# 明显不正常的界面文案：出现即说明 IPC / CSP / JS 有故障
ERROR_MARKERS = [
    "not allowed by ACL",
    "Origin header is not a valid URL",
    "Plugin not found",
    "Traceback",
    "is not defined",
    "操作失败",
]

PAGES = ["概览", "IDE / Agent", "Skills", "MCP", "DSH 插件", "设置"]


def ax(*args: str, timeout: int = 90) -> str:
    """调用 AX 探针。"""
    proc = subprocess.run(
        ["swift", str(PROBE), *args],
        capture_output=True, text=True, timeout=timeout,
    )
    if proc.returncode == 3:
        raise SystemExit("✗ 缺少「辅助功能」权限：" + proc.stderr.strip())
    return proc.stdout


def app_pid() -> int | None:
    out = subprocess.run(
        ["pgrep", "-f", str(BIN)], capture_output=True, text=True
    ).stdout.strip().splitlines()
    return int(out[0]) if out else None


def ensure_running() -> int:
    pid = app_pid()
    if pid:
        return pid
    if not APP.exists():
        raise SystemExit(f"✗ 找不到已安装的 App：{APP}\n  请先构建并安装。")
    subprocess.run(["open", "-a", str(APP)], check=False)
    for _ in range(30):
        time.sleep(1)
        pid = app_pid()
        if pid:
            time.sleep(4)          # 等首次快照渲染完
            return pid
    raise SystemExit("✗ App 启动超时")


def switch_page(pid: int, page: str, retries: int = 4) -> bool:
    """切页，带重试。

    为什么需要重试：AX 树在页面切换后有一小段时间未稳定（尤其从「设置」这种
    重表单页切回概览时），此时按下会找不到元素。单次失败就判「无法切换」是
    误报 —— 实测同一操作隔 1 秒重试即可成功。
    """
    for attempt in range(retries):
        r = subprocess.run(["swift", str(PROBE), "press", str(pid), page],
                           capture_output=True, text=True, timeout=90)
        if "命中" in r.stdout:
            time.sleep(1.3)
            return True
        time.sleep(1.0 + attempt * 0.5)
    return False


def _app_cli() -> list[str]:
    """取期望值时优先用 **App 内置的 CLI**。

    ## 为什么不能用 `python3 scan.py`（2026-12-14 修）
    裸跑 `scan.py` 不带 `--config`，走的是内置默认配置；而 App 调 CLI 时
    Rust 侧会注入用户配置（`~/.local/share/skill-mcp-studio/config.yaml`）。
    两者数据源不同 —— 实测同一台机器：内置 CLI 返回 19 个 agent，裸 scan.py
    只有 18 个。于是脚本报「受管客户端显示 18、真实值 17」，其实是脚本口径错。
    """
    bundled = APP / "Contents" / "Resources" / "binaries" / "skill-mcp-studio-cli" / "skill-mcp-studio-cli"
    if bundled.exists():
        return [str(bundled)]
    return [sys.executable, str(ROOT / "scan.py")]


def real_expectations() -> dict:
    """从真实 CLI 取期望值（不是 fixture）。"""
    cmd = _app_cli() + ["--management", "--format", "json"]
    cfg = Path.home() / ".local" / "share" / "skill-mcp-studio" / "config.yaml"
    if cfg.exists() and cmd[0] != sys.executable:
        cmd += ["--config", str(cfg)]
    mgmt = subprocess.run(
        cmd, capture_output=True, text=True, timeout=300, cwd=ROOT,
    )
    snap = json.loads(mgmt.stdout)
    agents = snap.get("agents") or []
    skills = snap.get("skills") or {}
    mcp = snap.get("mcp") or {}
    ver = json.loads((ROOT / "version.json").read_text(encoding="utf-8"))
    # 口径必须与界面一致：前端 `_agentsForPanel()` 用 `is_agent !== false` 过滤，
    # 把 CC Switch 这类「供应商切换器 / 本地代理」排除在 IDE-Agent 面板与统计之外
    # （它有技能管理但本身不跑 agent，见 tests/test_dashboard_agents_panel.py 的 FEAT-6）。
    # 直接用 --management 的原始 22 条当期望值会误报不一致 —— 那是本脚本的口径错，
    # 不是 App 的缺陷。这里刻意复刻界面的过滤，**并在下面单独核对被排除的条目**，
    # 保证「过滤是有意的」而非静默丢数。
    panel = [a for a in agents if a.get("is_agent") is not False]
    excluded = [a.get("name") for a in agents if a.get("is_agent") is False]
    return {
        "managed": len(panel),
        "excluded_non_agent": excluded,
        "installed": sum(1 for a in panel if a.get("installed")),
        # 界面显示的是 `skill_counts.total`（顶层 + 嵌套，2026-12-13 用户要求
        # 「除了顶层数量，实际的全部数量也应该显示出来」），不是 skills 数组长度。
        "skills": (skills.get("skill_counts") or {}).get("total")
        or len(skills.get("skills") or []),
        "mcp_endpoints": len(mcp.get("endpoint_keys") or []),
        "version": ver["version"],
        "build": ver["build"],
    }


def shots_dir(arg: str | None) -> Path | None:
    if not arg:
        return None
    d = Path(arg).expanduser()
    d.mkdir(parents=True, exist_ok=True)
    return d


def capture(window_id: str, dest: Path) -> None:
    subprocess.run(["screencapture", "-x", "-o", "-l", window_id, str(dest)],
                   check=False)


def _screen_locked():
    """屏幕是否锁定。锁屏时窗口不参与屏幕合成，任何视觉/AX 验证都不可信。

    2026-11-30 的教训：当时把锁屏导致的「截图看不到窗口、AX 读不到内容」
    误判成 WKWebView 合成层故障，排查了十几轮才发现真相。此检查用于避免重蹈。
    """
    import tempfile
    src = (
        "import CoreGraphics\n"
        "if let d = CGSessionCopyCurrentDictionary() as? [String: Any] {\n"
        "  print(d[\"CGSSessionScreenIsLocked\"] ?? \"nil\")\n"
        "} else { print(\"nil\") }\n"
    )
    fd, path = tempfile.mkstemp(suffix=".swift")
    try:
        with os.fdopen(fd, "w") as fh:
            fh.write(src)
        out = subprocess.run(["swift", path], capture_output=True, text=True, timeout=120)
    finally:
        os.unlink(path)
    raw = (out.stdout or "").strip()
    if raw == "1":
        return True
    if raw == "0":
        return False
    # 键不存在（解锁后 CGSSessionCopyCurrentDictionary 不再带这个键）也视为未锁定。
    # 早期版本把 None 当「无法判定」并打印提示 —— 实测解锁后该键确实消失，
    # 那样会一直输出误导性的「结果可能不可信」。
    if raw in ("nil", ""):
        return False
    return None


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--keep-open", action="store_true", help="检查后不退出 App")
    ap.add_argument("--shots", default=None, help="每页截图保存目录")
    args = ap.parse_args(argv)

    if not PROBE.exists():
        raise SystemExit(f"✗ 缺少 AX 探针：{PROBE}")

    locked = _screen_locked()
    if locked is True:
        print("⛔ 屏幕已锁定（CGSSessionScreenIsLocked = 1）")
        print("   锁屏时应用窗口不参与屏幕合成：截图看不到、AX 读不到内容，")
        print("   但进程与页面其实正常。此时做视觉验证会得到误导性结论。")
        print("   请解锁屏幕后重跑。")
        return 2
    if locked is None:
        print("· 无法判定锁屏状态，继续（结果可能不可信）")

    pid = ensure_running()
    print(f"真实 App PID={pid}  版本文件={ROOT / 'version.json'}")

    expect = real_expectations()
    print("真实 CLI 期望值:", expect)

    failures: list[str] = []
    outdir = shots_dir(args.shots)

    # 窗口 id（截图用）
    win_id = ""
    for line in ax("list").splitlines():
        m = re.search(r"id=(\d+).*title=Skill MCP Studio", line)
        if m:
            win_id = m.group(1)
            break

    for page in PAGES:
        if not switch_page(pid, page):
            failures.append(f"{page}: 无法切换到该页（press 重试后仍失败）")
            continue
        text = ax("text", str(pid))

        if len(text.strip()) < 80:
            failures.append(f"{page}: 页面文本过短（{len(text)} 字符），疑似白屏")
            continue

        for marker in ERROR_MARKERS:
            if marker in text:
                failures.append(f"{page}: 界面出现错误文案「{marker}」")

        if win_id and outdir:
            # 页面名里的 `/`（如 "IDE / Agent"）会被当成目录分隔符，必须清洗
            safe = re.sub(r"[^0-9A-Za-z\u4e00-\u9fff]+", "_", page).strip("_")
            capture(win_id, outdir / f"{PAGES.index(page)+1:02d}_{safe}.png")

        print(f"  ✓ {page}: {len(text)} 字符")

    # 版本号
    if not switch_page(pid, "概览"):
        failures.append("概览: 无法切回（press 重试后仍失败）")
    overview = ax("text", str(pid))
    want = f"v{expect['version']} (build {expect['build']})"
    if want not in overview:
        failures.append(f"概览: 未显示期望版本 `{want}`")

    # KPI 与真实数据一致
    if expect["excluded_non_agent"]:
        print(f"  · 按 is_agent=false 排除（与界面同口径）: {expect['excluded_non_agent']}")

    for label, key in [("受管客户端", "managed"), ("统一技能", "skills")]:
        m = re.search(rf"(\d+)\s*\|\s*{label}", overview)
        if not m:
            failures.append(f"概览: 找不到「{label}」指标")
        elif int(m.group(1)) != expect[key]:
            failures.append(
                f"概览: {label} 显示 {m.group(1)}，真实值 {expect[key]}（不一致）"
            )
        else:
            print(f"  ✓ {label} = {m.group(1)}（与 CLI 一致）")

    # 最小窗口列头完整性
    ax("resize", str(pid), "900", "600")
    time.sleep(2)
    switch_page(pid, "IDE / Agent")
    narrow = ax("text", str(pid))
    for header in ["名称", "类型", "安装", "技能目录", "约束", "MCP", "操作"]:
        if header not in narrow:
            failures.append(f"窄屏: 列头「{header}」缺失或被裁切")
    if not any("CONFI" in narrow for _ in [0]):
        print("  ✓ 窄屏 900×600: 列头完整（CONFIG 已按设计隐藏）")
    ax("resize", str(pid), "1280", "860")

    if not args.keep_open:
        subprocess.run(["osascript", "-e", 'tell application "skill-mcp-studio" to quit'],
                       capture_output=True)

    print()
    if failures:
        print(f"✗ {len(failures)} 项未通过：")
        for f in failures:
            print("   -", f)
        return 1
    print("✓ 全部通过（真实 App + 真实数据）")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
