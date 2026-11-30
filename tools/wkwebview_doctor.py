#!/usr/bin/env python3
"""诊断「App 窗口打开但内容空白」这类 WKWebView 故障。

## 背景

2026-11-30 遇到过：`/Applications/skill-mcp-studio.app` 启动后窗口只剩标题栏，
内容区全空。排查过多轮后确认与代码无关 —— 把前端换成
`<h1>STATIC OK</h1>` + 一行 JS 的最小页面重新构建，**真机同样白屏**。

真实原因在宿主环境：WKWebView 的 GPU/Networking XPC 子进程连接失效
（系统日志可见 `XPCServiceEventHandler: Received unexpected XPC event type: error`
与 `XPC_ERROR_CONNECTION_INVALID`）。

本脚本把这些排查步骤固化下来，避免每次重新摸索。

## 用法

    python3 tools/wkwebview_doctor.py            # 只诊断，不改任何东西
    python3 tools/wkwebview_doctor.py --clean    # 清理孤儿 WebKit 进程（需确认）
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

APP = Path("/Applications/skill-mcp-studio.app")
BUNDLE_ID = "io.skillmcp.studio"
WK_DATA = Path.home() / "Library" / "WebKit" / BUNDLE_ID


def run(cmd: list[str]) -> tuple[int, str]:
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
        return p.returncode, (p.stdout or "") + (p.stderr or "")
    except (subprocess.TimeoutExpired, FileNotFoundError) as e:
        return 1, str(e)


def app_running() -> list[str]:
    code, out = run(["pgrep", "-fl", str(APP / "Contents/MacOS/skill-mcp-studio")])
    return [ln for ln in out.splitlines() if ln.strip()] if code == 0 else []


def orphan_webkit(kind: str) -> list[int]:
    """找出父进程已消失的 WebKit 子进程。"""
    code, out = run(["pgrep", "-f", f"com.apple.WebKit.{kind}"])
    if code != 0:
        return []
    result = []
    for pid in out.split():
        pc, parent = run(["ps", "-o", "ppid=", "-p", pid])
        parent = parent.strip()
        if pc != 0 or not parent or parent == "1":
            result.append(int(pid))
    return result


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--clean", action="store_true",
                    help="清理孤儿 WebKit 进程（默认只报告）")
    args = ap.parse_args(argv)

    problems: list[str] = []
    hints: list[str] = []

    print("== 0. 屏幕锁定状态（最高优先级，先排除这一项）==")
    # 锁屏时：应用窗口不参与屏幕合成 ⟹ 截图看不到；辅助功能树不返回窗口内容
    # ⟹ AX 读不到；但进程、WKWebView、JS 全都照常运行（WebContent 仍有内存）。
    # 这与「页面渲染失败」的表现几乎一样，是最容易误判的一项 ——
    # 2026-11-30 就在这上面误判了十几轮，把锁屏当成了 WKWebView 故障。
    locked = None
    cg = Path("/tmp/_dsh_cgsession.swift")
    cg.write_text(
        "import CoreGraphics\n"
        "if let d = CGSessionCopyCurrentDictionary() as? [String: Any] {\n"
        "  print(d[\"CGSSessionScreenIsLocked\"] ?? \"nil\")\n"
        "} else { print(\"nil\") }\n",
        encoding="utf-8",
    )
    code, out = run(["swift", str(cg)])
    cg.unlink(missing_ok=True)
    if code == 0 and out.strip():
        locked = out.strip()

    # 解锁后该键会从 CGSession 字典中消失（返回 nil）—— 那是「未锁定」而非「未知」
    if locked in ("nil", ""):
        locked = "0"
    if locked == "1":
        print("  ⛔ 屏幕已锁定（CGSSessionScreenIsLocked = 1）")
        problems.append("屏幕处于锁定状态 —— 此时任何窗口验证都不可信")
        hints.append(
            "解锁屏幕后重新运行本工具：锁屏时窗口不参与合成，"
            "截图看不到、AX 读不到，但页面其实已正常加载"
        )
    elif locked == "0":
        print("  ✓ 屏幕未锁定")
    else:
        print(f"  · 无法读取锁屏状态（{locked!r}）")

    print("\n== 1. App 与产物 ==")
    if APP.exists():
        print(f"  ✓ {APP}")
        exe = APP / "Contents/MacOS/skill-mcp-studio"
        if exe.exists():
            size_mb = exe.stat().st_size / 1024 / 1024
            print(f"    binary 大小: {size_mb:.1f} MB")
            if size_mb < 8:
                problems.append("App 二进制异常偏小，可能前端资源未嵌入")
        else:
            problems.append("App 主可执行文件缺失")
    else:
        problems.append(f"{APP} 不存在 —— 先跑 cargo tauri build 并 ditto 安装")
        print(f"  ✗ {APP}")

    dist = Path(__file__).resolve().parents[1] / "gui" / "dist" / "dashboard.html"
    if dist.exists():
        print(f"  ✓ dist 产物存在（{dist.stat().st_size // 1024} KB）")
    else:
        problems.append("gui/dist/dashboard.html 缺失 —— 先跑 scripts/build_gui.py")
        print("  ✗ dist 产物缺失")

    print("\n== 2. 运行中的进程 ==")
    procs = app_running()
    print(f"  App 进程: {len(procs)}")
    for ln in procs[:3]:
        print(f"    {ln[:100]}")
    if len(procs) > 1:
        problems.append(f"有 {len(procs)} 个 App 实例并存 —— 可能抢占窗口")
        hints.append("退出全部实例后再启动一个：pkill -f skill-mcp-studio")

    for kind in ("GPU", "Networking", "WebContent"):
        orphans = orphan_webkit(kind)
        total = len(run(["pgrep", "-f", f"com.apple.WebKit.{kind}"])[1].split())
        print(f"  WebKit.{kind}: 共 {total} 个，其中孤儿 {len(orphans)} 个")
        if orphans:
            problems.append(f"存在 {len(orphans)} 个孤儿 WebKit.{kind} 进程")
            if args.clean:
                for pid in orphans:
                    run(["kill", "-9", str(pid)])
                print(f"    已清理: {orphans}")
                hints.append("清理后请重新启动 App 观察是否恢复")

    print("\n== 3. 渲染层：页面加载 ≠ 绘制到屏幕 ==")
    # WebContent 的 RSS 能区分「页面没加载」和「加载了但没画出来」——
    # 这两种情况的处置完全不同（前者查构建，后者查图形栈），必须分开判。
    code, out = run(["pgrep", "-f", "com.apple.WebKit.WebContent"])
    rss_list = []
    for pid in out.split():
        c2, r = run(["ps", "-o", "rss=", "-p", pid])
        if c2 == 0 and r.strip().isdigit():
            rss_list.append(int(r.strip()) // 1024)
    loaded = [m for m in rss_list if m >= 30]
    if loaded:
        print(f"  WebContent 内存: {sorted(loaded, reverse=True)[:3]} MB —— ≥30MB 视为**已加载页面**")
        hints.append(
            "WebContent 已加载但仍看不见 ⟹ 故障在合成/绘制层，不是代码或构建。"
            "这类问题用户态无法修复，只能重启系统"
        )
    elif rss_list:
        print(f"  WebContent 内存: {sorted(rss_list, reverse=True)[:3]} MB —— 偏低，可能未加载")
        problems.append("WebContent 内存偏低，页面可能未真正加载")
    else:
        print("  （无 WebContent 进程）")

    # 窗口存在但截图不可见 ⟹ 合成层问题
    code, out = run([
        "osascript", "-e",
        'tell application "System Events" to get name of every process whose visible is true',
    ])
    if "skill-mcp-studio" in out:
        print("  ✓ 进程在「可见应用」列表中")
    else:
        print("  · 进程不在可见应用列表（可能已退出）")

    print("\n== 4. WebKit 数据目录 ==")
    if WK_DATA.exists():
        print(f"  ✓ {WK_DATA}")
        size = sum(f.stat().st_size for f in WK_DATA.rglob("*") if f.is_file())
        print(f"    体积: {size / 1024:.0f} KB")
    else:
        print(f"  · {WK_DATA} 不存在（首次启动会创建）")

    print("\n== 5. 系统日志中的 WebKit 错误（近 5 分钟）==")
    code, out = run([
        "log", "show", "--predicate", 'process CONTAINS "WebKit"',
        "--last", "5m", "--style", "compact",
    ])
    key = [ln for ln in out.splitlines()
           if re.search(r"unexpected XPC event type|XPC_ERROR_CONNECTION_INVALID|GPU.*error",
                        ln, re.I)]
    if key:
        for ln in key[:5]:
            print(f"  ! {ln.strip()[:150]}")
        problems.append("WebKit 的 XPC 子进程连接异常")
        hints.append(
            "这是宿主环境故障，重启系统（或退出登录再登入）通常可恢复；"
            "清理孤儿进程往往不够"
        )
    else:
        print("  （未见相关错误）")

    print("\n== 结论 ==")
    if not problems:
        print("  ✓ 未发现环境问题。若仍白屏，请提供截图与上面的输出。")
        return 0

    print(f"  ✗ 发现 {len(problems)} 个问题：")
    for p in problems:
        print(f"    - {p}")
    if hints:
        print("\n  建议：")
        for h in hints:
            print(f"    · {h}")
    print("\n  如何区分「代码问题」与「环境问题」：")
    print("    · 屏幕锁定   ⟹ 先解锁。锁屏时窗口不可见是正常行为，不是故障")
    print("    · 代码侧健康 ⟹ python3 tools/dist_render_check.py 通过")
    print("    · 环境故障   ⟹ 上面的检查有 WebKit 孤儿进程 / XPC 错误，")
    print("                   且「最小静态页也白屏」")
    print("\n  提示：本诊断不修改任何东西（除 --clean）。")
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
