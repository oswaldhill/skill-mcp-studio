"""前端不得有「引用了不存在的标识符」这类错误（2026-12-02）。

## 为什么单独一个文件

用户实测报错：

    操作失败：检查返回无法解析：
    ReferenceError: Can't find variable: syncUpgradeAllButton

根因是**作用域错位**：函数定义在某个 IIFE/域内，调用点却在另一个作用域。

## 为什么既有测试没抓到

`test_skills_toolbar_slimming.py` 里那条断言只检查**源码字符串里有这行**
（`assertIn("syncUpgradeAllButton()", tail)`）—— 有这行，但运行时找不到。
静态 grep 永远发现不了作用域问题。

本文件改用**真实执行**：用 headless Chrome 加载构建产物，捕获所有
`error` / `unhandledrejection`，任何一个 `ReferenceError` 都算失败。

## 覆盖的典型错法

| 错法 | 症状 |
|---|---|
| 函数在 IIFE 内、调用在 IIFE 外 | `X is not defined` |
| `const` 垫片与函数声明同名同层 | `Cannot access 'X' before initialization` |
| 导出到错误的域 | 导出表达式本身抛 `X is not defined` |
| 注释/插入位置打断了函数体 | 语法或引用错误 |

这三类都不会被 `node --check` 发现（语法合法），只能靠运行。
"""

from __future__ import annotations

import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "gui" / "dist"


def _chrome() -> str | None:
    for p in ("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
              "/Applications/Chromium.app/Contents/MacOS/Chromium"):
        if Path(p).exists():
            return p
    return None


@unittest.skipUnless(DIST.joinpath("app.js").exists(), "需要先构建 gui/dist")
class NoReferenceErrorTest(unittest.TestCase):
    """构建产物在真实浏览器里加载时，不得抛 ReferenceError。"""

    def _run(self, budget_ms: int = 9000) -> list[str]:
        chrome = _chrome()
        if not chrome:
            self.skipTest("需要 Chrome")
        page = DIST / "dashboard.html"
        with tempfile.TemporaryDirectory(prefix="dsh-ref-check-") as prof:
            proc = subprocess.run(
                [chrome, "--headless", "--disable-gpu", "--no-sandbox",
                 # 必须带 mock keychain：否则 Chrome 会去访问 macOS 钥匙串，
                 # 在没有对应条目的机器上弹出「找不到用于储存 Chrome 的钥匙串」
                 # 系统对话框，卡住无头进程（2026-12-02 实测用户被弹窗打断）。
                 "--use-mock-keychain",
                 "--enable-logging=stderr", "--v=0",
                 f"--user-data-dir={prof}",
                 f"--virtual-time-budget={budget_ms}",
                 "--window-size=1280,860", "--dump-dom",
                 page.resolve().as_uri()],
                capture_output=True, text=True, timeout=180,
            )
        log = proc.stderr or ""
        bad = []
        for m in re.finditer(r'"([^"]*(?:ReferenceError|is not defined|'
                             r'Cannot access .* before initialization)[^"]*)"', log):
            bad.append(m.group(1))
        return bad

    def test_no_reference_errors_on_load(self):
        errors = self._run()
        self.assertEqual(
            errors, [],
            "前端加载时抛引用错误（多为作用域错位：函数在 A 处定义、B 处调用）：\n  "
            + "\n  ".join(errors[:5]),
        )

    def test_every_sms_export_resolves(self):
        """`SMS.<域>.<名>` 引用的标识符必须真的能取到。

        用户在「检查更新」里踩的正是这条：`SMS.mcp.syncUpgradeAllButton`
        在导出对象里，但那个函数属于另一个域 —— 取到的是 `undefined`，
        调用即 ReferenceError。
        """
        app = (DIST / "app.js").read_text(encoding="utf-8")
        # 收集所有 SMS.<域>.<成员> 形式的外部访问
        refs = set(re.findall(r"SMS\.(\w+)\.(\w+)\s*\(", app))
        if not refs:
            self.skipTest("未发现 SMS.* 外部调用")
        # 检查每个被访问成员是否出现在对应域的 return { ... } 里
        missing = []
        for domain, member in sorted(refs):
            # 该域 return 块（粗略：域声明后到下一个域声明之间）
            m = re.search(rf"const {domain} = \(\(\) => \{{", app)
            if not m:
                continue
            start = m.end()
            nxt = re.search(r"\n  const \w+ = \(\(\) => \{", app[start:])
            body = app[start:start + (nxt.start() if nxt else 20000)]
            if f"\n      {member}," not in body and f" {member}," not in body:
                # 可能导出行内联（A, B, C,）
                if not re.search(rf"[\s{{,]{member}\s*[,}}]", body.split("return {")[-1]
                                 if "return {" in body else ""):
                    missing.append(f"SMS.{domain}.{member}")
        self.assertEqual(
            missing, [],
            "这些 `SMS.<域>.<成员>` 在对应域的导出里找不到（多半是导出到了错误的域）：\n  "
            + "\n  ".join(missing[:8]),
        )


if __name__ == "__main__":
    unittest.main()
