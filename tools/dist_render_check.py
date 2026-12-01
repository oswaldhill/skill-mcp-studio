#!/usr/bin/env python3
"""用系统自带 Chrome 无头渲染 `gui/dist/dashboard.html`，验证前端产物是否健康。

## 为什么需要这个工具（而不是只靠真实 App）

真实 App 的六页验证（`tools/app_visual_check.py`）是**最终**判据，但它依赖
WKWebView 与辅助功能权限。实测遇到过 WKWebView 整个渲染进程失效：连
`<h1>HELLO MINI</h1>` 的静态页都渲染不出来，而 `git stash` 回退到已知良好版本
后同样白屏 —— 证明是宿主环境故障，与代码无关。

那种情况下若没有替代手段，G1 的每一批改动都会卡在「无法验证」。本工具补上这一层：

- 用 **Chrome 无头**（系统自带，无需下载）加载 dist 产物
- `--dump-dom` 拿到**执行完 JS 之后**的 DOM
- 断言关键区块有内容、版本号正确、无 console 错误

它验证的是「前端产物本身是否健康」，**不替代**真实 App 的最终验收，
也**不能**验证依赖 Tauri IPC 的路径（Chrome 里没有 `window.__TAURI__`，
数据会走 `SAMPLE_MGMT` 兜底）。

## 用法

    python3 tools/dist_render_check.py
    python3 tools/dist_render_check.py --json
    python3 tools/dist_render_check.py --keep-dom /tmp/rendered.html
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "gui" / "dist" / "dashboard.html"
CHROME_CANDIDATES = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
]

# 渲染后必须出现的区块（类名计数下限）。阈值刻意宽松：
# 这里要证明「JS 跑起来并把内容填进 DOM」，不是精确断言业务数据
# （Chrome 无 IPC，数据来自 SAMPLE_MGMT 兜底）。
EXPECT_SECTIONS = {
    "nav-item": 5,        # 侧栏六个导航项
    "stat-card": 5,       # 概览六张统计卡
    "skill-table": 1,     # 技能表容器
}

# 出现即说明渲染链路断了
ERROR_MARKERS = [
    "ReferenceError",
    "is not defined",
    "Cannot read",
    "Uncaught",
]


def find_chrome() -> str | None:
    for path in CHROME_CANDIDATES:
        if Path(path).is_file():
            return path
    return None


# 注入到页面最前面的错误采集器：把未捕获异常与 console.error 写进 DOM，
# 这样 `--dump-dom` 就能把它们带回来。
#
# 为什么不直接看 Chrome 的 stderr：默认 `--v=0` 下页面级 JS 异常不会进 stderr，
# 实测植入 `ReferenceError` 后 stderr 仍是空的 —— 若不注入采集器，
# 本工具会对「有未捕获错误」的产物误报健康。
_ERROR_COLLECTOR = """
<script>
window.__probeErrors = [];
window.addEventListener('error', function (e) {
  window.__probeErrors.push('JSERR: ' + (e.message || e.error));
});
window.addEventListener('unhandledrejection', function (e) {
  window.__probeErrors.push('REJECT: ' + ((e.reason||{}).message || e.reason));
});
var _ce = console.error;
console.error = function () {
  window.__probeErrors.push('CONSOLE: ' + Array.from(arguments).join(' '));
  return _ce.apply(console, arguments);
};
window.addEventListener('load', function () {
  setTimeout(function () {
    var d = document.createElement('div');
    d.id = '__probe_errors__';
    d.textContent = window.__probeErrors.join(' | ') || 'NONE';
    document.body.appendChild(d);
  }, 300);
});
</script>
"""


def render(chrome: str, url: str, budget_ms: int = 10000) -> tuple[str, str]:
    """返回 (渲染后的 DOM, stderr)。"""
    # 用临时副本注入采集器，绝不改动真实 dist 产物
    import tempfile
    src = DIST.read_text(encoding="utf-8")
    injected = src.replace("<head>", "<head>" + _ERROR_COLLECTOR, 1)
    with tempfile.NamedTemporaryFile(
        "w", suffix=".html", dir=str(DIST.parent), delete=False, encoding="utf-8"
    ) as fh:
        fh.write(injected)
        probe_path = Path(fh.name)
    try:
        # `--use-mock-keychain`：与 tests/_gui_interaction.py 同理，无头 Chrome
        # 默认会拿临时 profile 去真实 login 钥匙串取 `Chrome Safe Storage`，
        # ACL 不匹配时每次运行都弹「找不到用于储存“Chrome”的钥匙串」。本工具
        # 只做渲染校验，用内存假钥匙串即可，弹窗消失且渲染结果不变。
        #
        # `--user-data-dir`：只加 mock keychain 仍不够。2026-12-01 实测：
        # 带上 --use-mock-keychain 后 Chrome 依然会在
        # ~/Library/Application Support/Google/Chrome-headless/ 下新建
        # scoped_dirXXXXXX 临时 profile（累积过 367 个 / 973MB）。显式指定
        # 一次性目录可让 Chrome 不再向用户目录堆积，退出即随 TemporaryDirectory 清理。
        with tempfile.TemporaryDirectory(prefix="dsh-render-profile-") as profile:
            proc = subprocess.run(
                [
                    chrome,
                    "--headless",
                    "--use-mock-keychain",
                    f"--user-data-dir={profile}",
                    "--disable-gpu",
                    "--no-sandbox",
                    "--allow-file-access-from-files",
                    "--dump-dom",
                    f"--virtual-time-budget={budget_ms}",
                    probe_path.resolve().as_uri(),
                ],
                capture_output=True, text=True, timeout=budget_ms / 1000 + 60,
            )
    finally:
        probe_path.unlink(missing_ok=True)
    return proc.stdout, proc.stderr


def check(dom: str) -> dict:
    findings: dict = {"sections": {}, "errors": [], "version": None}

    for cls, minimum in EXPECT_SECTIONS.items():
        n = dom.count(cls)
        findings["sections"][cls] = n
        if n < minimum:
            findings["errors"].append(
                f"区块 .{cls} 只出现 {n} 次（应 ≥ {minimum}）：JS 可能未完成渲染"
            )

    m = re.search(r"v(\d+\.\d+\.\d+) \(build (\d+)\)", dom)
    if m:
        findings["version"] = f"v{m.group(1)} (build {m.group(2)})"
    else:
        findings["errors"].append("渲染后的 DOM 里找不到版本号：页脚未渲染")

    # 六页的 DOM 锚点：证明六个页面容器与关键节点都在产物里。
    # 这**不是** L4 真机验证的替代 —— 它只证明「结构在」，不证明
    # 「渲染正确、数据填对」。但它能在不使用屏幕的情况下发现
    # 「某页容器被误删 / id 改名」这类回归。
    PAGES = {
        "概览": ["page-overview", "count-agents", "count-skills"],
        "IDE/Agent": ["page-agents", "agents-list"],
        "Skills": ["page-skills", "skills-list", "skill-filter-count"],
        "MCP": ["page-mcp", "mcp-clients"],
        "DSH": ["page-dsh", "dsh-body"],
        "设置": ["page-settings", "settings-tabs"],
    }
    findings["pages"] = {}
    for name, ids in PAGES.items():
        hit = [i for i in ids if f'id="{i}"' in dom]
        findings["pages"][name] = f"{len(hit)}/{len(ids)}"
        if len(hit) != len(ids):
            missing = [i for i in ids if i not in hit]
            findings["errors"].append(f"页面「{name}」缺少 DOM 锚点：{missing}")

    for marker in ERROR_MARKERS:
        if marker in dom:
            findings["errors"].append(f"DOM 中出现错误文案「{marker}」")

    # 采集器结果：这是唯一能抓到「未捕获异常但 DOM 仍渲染」的手段
    m = re.search(r'id="__probe_errors__"[^>]*>([^<]*)<', dom)
    if not m:
        findings["errors"].append("错误采集器未回报（页面可能未执行到 load）")
    else:
        payload = m.group(1).strip()
        if payload and payload != "NONE":
            findings["errors"].append(f"页面出现未捕获错误：{payload[:300]}")

    return findings


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--keep-dom", default=None, help="把渲染后的 DOM 存到这里")
    ap.add_argument("--budget", type=int, default=10000, help="虚拟时间预算(ms)")
    args = ap.parse_args(argv)

    chrome = find_chrome()
    if not chrome:
        print("✗ 找不到 Chrome/Chromium/Edge —— 本工具需要其中之一", file=sys.stderr)
        return 2
    if not DIST.exists():
        print(f"✗ {DIST} 不存在；先跑 python3 scripts/build_gui.py", file=sys.stderr)
        return 2

    url = DIST.resolve().as_uri()
    try:
        dom, stderr = render(chrome, url, args.budget)
    except subprocess.TimeoutExpired:
        print("✗ Chrome 渲染超时", file=sys.stderr)
        return 2

    if not dom.strip():
        print("✗ Chrome 未返回 DOM（渲染失败）", file=sys.stderr)
        return 2

    findings = check(dom)
    if args.keep_dom:
        Path(args.keep_dom).write_text(dom, encoding="utf-8")

    if args.json:
        print(json.dumps({**findings, "dom_bytes": len(dom)}, ensure_ascii=False, indent=2))
    else:
        print(f"引擎: Chrome({Path(chrome).name})  渲染后 DOM: {len(dom)} 字节")
        for cls, n in findings["sections"].items():
            print(f"  .{cls:<14} {n:4d} 处")
        print(f"  版本号渲染: {findings['version'] or '(未找到)'}")
        if findings.get("pages"):
            parts = " ".join(f"{k}{v}" for k, v in findings["pages"].items())
            print(f"  六页 DOM 锚点: {parts}")
        print()
        if findings["errors"]:
            print(f"✗ {len(findings['errors'])} 项未通过：")
            for e in findings["errors"]:
                print("   -", e)
            # Chrome 的 stderr 里 JS 异常也会现形（过滤掉 GPU/显示噪音）
            js_errs = [
                ln for ln in stderr.splitlines()
                if re.search(r"ERROR.*(?:JavaScript|Uncaught|ReferenceError)", ln)
            ]
            for e in js_errs[:5]:
                print("   - stderr:", e.strip()[:160])
            return 1
        print("✓ 前端产物渲染健康（Chrome 无头）")
        print("  注：本检查不覆盖依赖 Tauri IPC 的数据路径；真实 App 六页验证仍须另做。")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
