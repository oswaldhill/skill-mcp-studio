#!/usr/bin/env python3
"""G1 总验收：一条命令跑完所有可执行的验证层，并明确报告未完成项。

## 为什么需要它

G1 的验证手段散在多个工具里，各有边界：

| 层 | 工具 | 引擎/目标 | 覆盖 | 需要屏幕 |
|---|---|---|---|---|
| L1 结构 | `check_top_level_symbols.py` | 源码静态分析 | 顶层符号数 / 同名覆盖 / 整包包裹 | 否 |
| L2 引擎 | `jsc_smoke.py` | JavaScriptCore | 脚本能解析并执行到结束 | 否 |
| L3 渲染 | `dist_render_check.py` | Blink（Chrome） | DOM 渲染 + 无未捕获错误 | 否 |
| L3.6 数据 | （内联） | CLI | `--management` 产出正确结构 | 否 |
| L4 真机 | `app_visual_check.py` | WKWebView | 六页视觉 + 真实数据 + IPC | **是** |

本脚本按序执行，**区分「通过 / 失败 / 不可用」三种结果**，不把「不可用」
算成「通过」，也不把它算成「失败」。

## 用法

    python3 tools/verify_g1.py
    python3 tools/verify_g1.py --shots /tmp/g1-final   # L4 通过时顺带存截图
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

PASS, FAIL, BLOCKED, SKIP = "PASS", "FAIL", "BLOCKED", "SKIP"


def run(cmd: list[str], timeout: int = 600) -> tuple[int, str]:
    p = subprocess.run(cmd, capture_output=True, text=True, cwd=ROOT, timeout=timeout)
    return p.returncode, ((p.stdout or "") + (p.stderr or "")).strip()


def layer_struct() -> tuple[str, str]:
    code, out = run([sys.executable, "tools/check_top_level_symbols.py"])
    if code != 0:
        return FAIL, out[-300:]
    zero = "顶层函数          0" in out or "顶层函数        0" in out
    wrapped = "整包包裹        YES" in out or "整包包裹       YES" in out
    dups = "同名覆盖          0" in out or "同名覆盖        0" in out
    if zero and wrapped and dups:
        return PASS, "顶层 0 / 整包包裹 YES / 同名覆盖 0"
    return FAIL, out[-400:]


def layer_engine() -> tuple[str, str]:
    code, out = run([sys.executable, "tools/jsc_smoke.py"], timeout=600)
    if code == 0:
        return PASS, out.splitlines()[0] if out else "JSC 通过"
    if code == 2 and "未找到 swift" in out:
        return SKIP, "无 swift，跳过"
    return FAIL, out[-400:]


def layer_render() -> tuple[str, str]:
    code, out = run([sys.executable, "tools/dist_render_check.py"], timeout=600)
    if code == 0:
        ver = next((ln for ln in out.splitlines() if "版本号渲染" in ln), "")
        return PASS, ver.strip() or "渲染通过"
    if code == 2:
        return SKIP, out[-200:] or "Chrome 不可用"
    return FAIL, out[-500:]


APP = Path("/Applications/skill-mcp-studio.app/Contents/MacOS/skill-mcp-studio")


def layer_install_fresh() -> tuple[str, str]:
    """检查 `/Applications` 里的 App 是否由**当前 HEAD** 构建。

    ## 为什么需要这一层

    真机验证（L4）跑的是 `/Applications` 里的那个 App，**不是** `target/` 下的
    构建产物。若忘了重新安装，看到的会是旧代码 —— 那种「验证通过」是假的。

    2026-11-30 实测踩到：`/Applications` 里的 App 是 02:32 构建的，
    此后已有 6 个提交改了 `gui/dashboard.html`。

    判据：已安装二进制的 sha256 必须等于 `target/` 下构建产物的 sha256。
    （比时间戳可靠：ditto 会保留原 mtime，时间对比会误判。）
    """
    built = ROOT / "src-tauri/target/release/bundle/macos/skill-mcp-studio.app/Contents/MacOS/skill-mcp-studio"
    if not APP.exists():
        return SKIP, "未安装到 /Applications"
    if not built.exists():
        return SKIP, "尚无构建产物（先跑 cargo tauri build）"

    import hashlib

    def sha(p: Path) -> str:
        h = hashlib.sha256()
        with p.open("rb") as fh:
            for chunk in iter(lambda: fh.read(1 << 20), b""):
                h.update(chunk)
        return h.hexdigest()

    a, b = sha(APP), sha(built)
    if a == b:
        return PASS, f"已安装与构建产物一致（{a[:12]}）"
    return FAIL, (
        f"已安装的 App 不是当前构建（装上 {a[:12]} / 构建 {b[:12]}）—— "
        "真机验证会看到旧代码。请 ditto 重新安装"
    )


def layer_data_chain() -> tuple[str, str]:
    """验证「App 会调用的 CLI」能在本机产出正确的真实数据。

    ## 它补的是什么

    L4 真机验证要检查「界面显示的数据与 CLI 一致」，但那需要屏幕。
    本层退一步验证**数据源头**：App 通过 `run_cli` 调用的正是这条 CLI
    （见 `src-tauri/src/lib.rs` 的 `cli_candidates`），若它能产出正确数字，
    那么「数据不对」就不是 G1 改动造成的。

    它**不能**替代 L4 —— 界面渲染、IPC 通路仍需真机确认。

    ## 期望值从哪来

    不写死任何数字：直接读 CLI 的 `--management` 输出，只断言「结构完整且非空」。
    具体数值（21 受管 / 172 技能等）属于环境事实，写死在脚本里会在别的
    机器上误报。
    """
    import json
    import shutil

    cli = None
    for cand in ("skill-mcp-studio", str(Path.home() / ".local/bin/skill-mcp-studio")):
        found = shutil.which(cand) or (cand if Path(cand).is_file() else None)
        if found:
            cli = found
            break
    if not cli:
        return SKIP, "本机未安装 CLI（App 也就无法取到数据）"

    try:
        p = subprocess.run([cli, "--management", "--format", "json"],
                           capture_output=True, text=True, timeout=300)
    except subprocess.TimeoutExpired:
        return FAIL, "CLI --management 超时（>300s）"
    if p.returncode != 0:
        return FAIL, f"CLI 执行失败 exit={p.returncode}: {(p.stderr or '')[:200]}"

    try:
        d = json.loads(p.stdout or "{}")
    except json.JSONDecodeError as e:
        return FAIL, f"CLI 输出不是合法 JSON: {e}"

    agents = d.get("agents") or []
    skills = (d.get("skills") or {}).get("skills") or []
    if not agents or not skills:
        return FAIL, f"数据结构不完整：agents={len(agents)} skills={len(skills)}"

    installed = sum(1 for a in agents if a.get("installed"))

    # 交叉核对：App 调用的是**已安装 CLI**，而 L4 的期望值取自仓库内 `scan.py`。
    # 若两者输出不一致，L4 会拿错误的「期望值」去比界面 —— 结论不可信。
    # 这里顺手比一次，把 L4 的前提钉住。
    scan_py = ROOT / "scan.py"
    if scan_py.exists() and Path(cli).resolve() != scan_py.resolve():
        try:
            q = subprocess.run([sys.executable, str(scan_py), "--management",
                                "--format", "json"],
                               capture_output=True, text=True, timeout=300, cwd=ROOT)
            e = json.loads(q.stdout or "{}")
        except (subprocess.TimeoutExpired, json.JSONDecodeError):
            return PASS, (f"{len(agents)} 客户端 / {len(skills)} 技能 / "
                          f"{installed} 已安装（仓库 scan.py 比对失败，仅报 CLI 结果）")
        e_agents = e.get("agents") or []
        e_skills = (e.get("skills") or {}).get("skills") or []
        if (len(e_agents), len(e_skills)) != (len(agents), len(skills)):
            return FAIL, (
                f"已安装 CLI 与仓库 scan.py 数据不一致"
                f"（CLI {len(agents)}/{len(skills)} vs "
                f"scan.py {len(e_agents)}/{len(e_skills)}）—— "
                "L4 的期望值取自 scan.py，不一致会让它误判"
            )

    return PASS, (f"{len(agents)} 客户端 / {len(skills)} 技能 / "
                  f"{installed} 已安装（CLI 与 scan.py 一致）")


def layer_real_app(shots: str | None) -> tuple[str, str]:
    cmd = [sys.executable, "tools/app_visual_check.py"]
    if shots:
        cmd += ["--shots", shots]
    code, out = run(cmd, timeout=900)
    if code == 0:
        return PASS, "六页 + 真实数据通过"
    # 退出码 2 = 前置条件不满足（当前实现里专用于「屏幕锁定」）
    if code == 2:
        first = next((ln for ln in out.splitlines() if ln.strip()), "")
        return BLOCKED, first.strip() or "前置条件不满足（如屏幕锁定）"
    return FAIL, out[-600:]


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--shots", default=None, help="L4 通过时保存六页截图到该目录")
    args = ap.parse_args(argv)

    results: list[tuple[str, str, str]] = []
    specs = [
        ("L1 结构", "顶层符号 / 同名覆盖 / 整包包裹", layer_struct),
        ("L2 引擎", "JavaScriptCore 执行（WKWebView 同引擎）", layer_engine),
        ("L3 渲染", "Blink 渲染 + 无未捕获错误", layer_render),
        ("L3.5 安装", "/Applications 里的 App 是否由当前 HEAD 构建", layer_install_fresh),
        ("L3.6 数据", "App 会调用的 CLI 能否产出真实数据", layer_data_chain),
        ("L4 真机", "WKWebView 六页 + 真实数据 + IPC",
         lambda: layer_real_app(args.shots)),
    ]

    for name, desc, fn in specs:
        print(f"\n{'=' * 62}\n{name} — {desc}\n{'=' * 62}")
        try:
            status, detail = fn()
        except subprocess.TimeoutExpired:
            status, detail = FAIL, "执行超时"
        results.append((name, status, detail))
        icon = {PASS: "✓", FAIL: "✗", BLOCKED: "⛔", SKIP: "·"}[status]
        print(f"{icon} {status}: {detail[:300]}")

    print(f"\n{'=' * 62}\n汇总\n{'=' * 62}")
    for name, status, detail in results:
        icon = {PASS: "✓", FAIL: "✗", BLOCKED: "⛔", SKIP: "·"}[status]
        print(f"  {icon} {name:<10} {status:<8} {detail[:60]}")

    passed = sum(1 for _, s, _ in results if s == PASS)
    failed = sum(1 for _, s, _ in results if s == FAIL)
    blocked = sum(1 for _, s, _ in results if s == BLOCKED)

    print(f"\n  通过 {passed} / 失败 {failed} / 不可用 {blocked} / 共 {len(results)}")

    if failed:
        print("\n✗ 有验证层失败 —— 这是代码问题，需修复。")
        return 1
    if blocked:
        print("\n⛔ 有验证层不可用（非代码问题）。")
        print("   当前最常见原因：屏幕锁定（CGSSessionScreenIsLocked = 1）。")
        print("   锁屏时应用窗口不参与合成，真机验证无法执行。")
        print("   解锁后重跑本脚本即可补做。")
        print("\n   在此之前，L1–L3 的通过**不能**替代真机验收：")
        print("   Chrome 里没有 window.__TAURI__，覆盖不到 IPC 与真实数据路径。")
        return 3
    if any(s == SKIP for _, s, _ in results):
        print("\n· 有验证层被跳过（环境缺少依赖），请在完整环境重跑。")
        return 0
    print("\n✓ 全部验证层通过 —— G1 验收完成。")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
