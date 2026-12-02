"""在访达中显示路径（2026-12-02）。

## 用户诉求

> 对于 skills 中的目录按钮，需要支持直接打开跳转的能力。

原来点路径只**复制**到剪贴板，提示写「复制后可粘贴到访达」——
多一步手工操作，而这一步完全没必要。

## 为什么单开一个 Rust 命令而不是复用 `open_url`

`open_url` 刻意只允许 http(s)：它是「把网页交给系统浏览器」的通道。
放宽成任意路径等于把系统 `open` 的完整能力暴露给 webview ——
一次 DOM 注入就能启动任意应用。

`reveal_path` 的能力窄得多：

| 约束 | 理由 |
|---|---|
| 必须是**绝对路径** | 相对路径以进程 cwd 解析，结果不可预期 |
| 必须**真实存在** | `canonicalize` 失败即拒绝 |
| 拒绝控制字符 | 换行会被 Windows `cmd` 当命令分隔符 |
| macOS 用 `open -R` | **只显示、不执行**。裸 `open` 对 `.app` 会启动、对可执行文件会运行 |
"""

from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

RS = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")


class RustCommandTest(unittest.TestCase):
    def test_command_exists_and_registered(self):
        self.assertIn("fn reveal_path(", RS)
        self.assertIn("reveal_path,", RS.split("invoke_handler")[1][:400],
                      "命令必须注册进 invoke_handler，否则前端调不到")

    def test_rejects_relative_path(self):
        start = RS.index("fn reveal_path(")
        body = RS[start:start + 1600]
        self.assertIn("is_absolute", body, "必须拒绝相对路径")

    def test_requires_existing_path(self):
        start = RS.index("fn reveal_path(")
        body = RS[start:start + 1600]
        self.assertIn("canonicalize", body, "必须校验路径存在")

    def test_rejects_control_chars(self):
        start = RS.index("fn reveal_path(")
        body = RS[start:start + 1600]
        self.assertIn("is_control", body, "必须拒绝控制字符")

    def test_macos_uses_dash_R_not_bare_open(self):
        """macOS 必须用 `open -R`（只显示）：裸 `open` 会执行 .app / 可执行文件。"""
        start = RS.index("fn reveal_path(")
        body = RS[start:start + 1800]
        self.assertIn('"-R"', body, "macOS 应使用 open -R")
        # 反证：不得出现裸 open + 单个路径参数的形式
        self.assertNotRegex(body, r'\("open",\s*vec!\[real\.display\(\)',
                            "不得用裸 open 直接打开目标（会执行它）")

    def test_does_not_reuse_open_url(self):
        """reveal_path 必须独立于 open_url 的 scheme 白名单。"""
        start = RS.index("fn reveal_path(")
        body = RS[start:start + 1600]
        self.assertNotIn("open_url", body)


class FrontendTest(unittest.TestCase):
    def test_reveal_button_rendered(self):
        self.assertIn("data-reveal=", HTML, "路径项应有 data-reveal 按钮")

    def test_copy_kept_as_secondary(self):
        self.assertIn("data-copy=", HTML, "复制能力应保留为次要动作")
        self.assertIn("pp-copy", HTML)

    def test_reveal_handler_registered(self):
        self.assertIn("[data-reveal]", HTML, "点击委托应处理 data-reveal")

    def test_tilde_is_expanded(self):
        """`~` 必须展开成绝对路径 —— Rust 侧只接受绝对路径。"""
        start = HTML.index("async function revealPath(")
        body = HTML[start:start + 1400]
        self.assertIn("_homeDir", body, "应展开 ~ 为主目录")
        self.assertIn('startsWith("~/")', body)

    def test_hint_mentions_open_not_copy(self):
        """提示文案要说明「打开」，不能还写着「复制后粘贴」。

        只查**非注释行**：源码注释里提到旧文案是在记录「改之前是什么样」。
        """
        # 剥掉块注释与行注释后再查：源码里那段注释在记录「改之前是什么样」。
        code = re.sub(r"/\*.*?\*/", "", HTML, flags=re.S)
        code = re.sub(r"^\s*//.*$", "", code, flags=re.M)
        self.assertNotIn("复制后可粘贴到访达", code,
                         "文案已过期：现在是直接打开")
        self.assertIn("在访达中显示", code)

    def test_no_window_open_for_local_path(self):
        """本地路径不能用 window.open —— 会被浏览器安全策略拦掉。"""
        start = HTML.index("async function revealPath(")
        body = HTML[start:start + 1400]
        self.assertNotIn("window.open", body)


if __name__ == "__main__":
    unittest.main()
