"""GUI 内联 JS 的变量作用域检查（2026-12-11）。

## 为什么需要这个测试

同一类 bug 出现了**三次**：

| 时间 | 变量 | 症状 |
|---|---|---|
| 12-10 | `stream` | 流式代码被插进了别的函数 |
| 12-10 | `_taskPoll` | 声明在外层 IIFE，访问不到 |
| 12-11 | `toolExtra` | 只写了使用，声明漏了 |

三次都是「`Can't find variable: xxx`」运行时错误 —— 静态字符串测试
（如 `assertIn`）抓不到，Chrome 探针也没走到那条路径。

## 做法

用 Node 解析 `gui/dist/app.js`，收集所有声明形式
（`let/const/var`、`function`、`class`、函数参数、`catch` 绑定），
再检查一批**关键动态变量**是否在声明集合里。

## 为什么只查白名单而不是全量

全量扫描会有大量误报（JS 内置全局、属性访问、简写对象等）。
白名单聚焦「我们手工插进去的动态变量」—— 正是出错的那一类。
新加变量时把它加进 `CRITICAL` 即可。
"""

import json
import shutil
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

#: 需要确保「被声明」的变量。
#:
#: 全部是 2026-12-09 之后手工插入的动态变量 —— 也就是出错过的那些。
CRITICAL = [
    # 流式
    "stream", "runStream", "ADV_STREAM", "advStreamStart", "advStreamPoll",
    # 任务弹窗（用 rAF 链，不再有 taskPoll 定时器）
    "taskStopped", "taskLastAt",
    # 工具调用（toolExtra 已在 2026-12-12 的时间线重排中移除，改为 _parts）
    "toolRuns", "_parts",
    # 输入保护
    "keepText", "keepPos",
    # 顾问域状态
    "ADVISOR_TOOLS", "ADVISOR_PENDING_TOOL", "ADVISOR_PENDING_TOOL_UI",
    "ADVISOR_IMAGES", "ADVISOR_RUN_CHAIN", "_pendingKind",
    # 图片
    "shrinkImage", "renderAdvAttach",
]

_JS = r"""
const fs = require("fs");
const src = fs.readFileSync(process.argv[2], "utf8");
const declared = new Set();
for (const re of [
  /\b(?:let|const|var)\s+([A-Za-z_$][\w$]*)/g,
  /\bfunction\s*\*?\s*([A-Za-z_$][\w$]*)/g,
  /\bclass\s+([A-Za-z_$][\w$]*)/g,
]) {
  let m;
  while ((m = re.exec(src))) declared.add(m[1]);
}
let pm;
const paramRe = /\(([^()]*)\)\s*(?:=>|\{)/g;
while ((pm = paramRe.exec(src))) {
  for (const a of pm[1].split(",")) {
    const n = a.trim().split("=")[0].trim().replace(/^\.\.\./, "");
    if (/^[A-Za-z_$][\w$]*$/.test(n)) declared.add(n);
  }
}
let cm;
const catchRe = /catch\s*\(\s*([A-Za-z_$][\w$]*)/g;
while ((cm = catchRe.exec(src))) declared.add(cm[1]);
process.stdout.write(JSON.stringify([...declared]));
"""


def _node() -> str | None:
    return shutil.which("node")


class JsScopeTest(unittest.TestCase):
    def test_critical_vars_are_declared(self):
        """关键动态变量必须在 app.js 里被声明过。"""
        node = _node()
        if not node:
            self.skipTest("需要 node")
        app_js = ROOT / "gui" / "dist" / "app.js"
        if not app_js.is_file():
            self.skipTest("dist/app.js 未构建")

        # `node -e` 下 `process.argv[2]` 的位置与脚本文件模式不同
        # （-e 时 argv[1] 之后才是额外参数，容易错位）。写成临时文件最稳。
        import tempfile
        with tempfile.NamedTemporaryFile("w", suffix=".js", delete=False,
                                         encoding="utf-8") as fh:
            fh.write(_JS)
            script = fh.name
        try:
            r = subprocess.run([node, script, str(app_js)],
                               capture_output=True, text=True, timeout=60)
        finally:
            Path(script).unlink(missing_ok=True)
        self.assertEqual(r.returncode, 0, r.stderr[:500])
        declared = set(json.loads(r.stdout or "[]"))
        self.assertGreater(len(declared), 500,
                           "声明集合过小，解析逻辑可能失效")

        missing = [v for v in CRITICAL if v not in declared]
        self.assertEqual(
            missing, [],
            "以下变量被使用但从未声明（运行时会 Can't find variable）：\n"
            + "\n".join(f"  - {v}" for v in missing))


if __name__ == "__main__":
    unittest.main()
