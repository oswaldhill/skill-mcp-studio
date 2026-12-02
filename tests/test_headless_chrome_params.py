"""所有启动 headless Chrome 的代码必须带 `--use-mock-keychain`（2026-12-02）。

## 为什么

Chrome 在 macOS 上启动时会访问系统钥匙串。若无头进程**不带**
`--use-mock-keychain`，某些机器上会弹出系统对话框：

    找不到钥匙串
    找不到用于储存"Chrome"的钥匙串。

这会让无头进程挂住等用户点击，测试超时；更糟的是它会**打断用户**
（用户实测截图反馈过一次）。

## 教训

`tests/_gui_interaction.py` 和 `tools/dist_render_check.py` 一直带着这个参数，
但我 2026-12-02 新写的 `test_gui_no_reference_errors.py` 漏了 —— 于是同一个
问题又出现了一次。所以用测试把它钉住：**任何新的 Chrome 启动点都必须带它**。
"""

from __future__ import annotations

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

#: 扫描范围：源码与工具（文档里的示例命令不在范围内）。
SCAN_SUFFIXES = {".py", ".sh"}


def _candidate_files() -> list[Path]:
    out = []
    for sub in ("tests", "tools", "scripts", "core"):
        base = ROOT / sub
        if not base.is_dir():
            continue
        for p in base.rglob("*"):
            if p.is_file() and p.suffix in SCAN_SUFFIXES:
                out.append(p)
    return out


class HeadlessChromeParamsTest(unittest.TestCase):
    def test_every_headless_chrome_launch_uses_mock_keychain(self):
        offenders = []
        for path in _candidate_files():
            try:
                text = path.read_text(encoding="utf-8")
            except (UnicodeDecodeError, OSError):
                continue
            # 含 --headless 的文件才可能是启动点
            if "--headless" not in text:
                continue
            # 注释里提到不算：要求存在**未注释**的 --use-mock-keychain
            for line in text.splitlines():
                stripped = line.lstrip()
                if stripped.startswith("#"):
                    continue
                if "--use-mock-keychain" in line:
                    break
            else:
                offenders.append(str(path.relative_to(ROOT)))
        self.assertEqual(
            offenders, [],
            "这些文件启动 headless Chrome 但没带 --use-mock-keychain，"
            "会在 macOS 上弹出「找不到钥匙串」系统对话框并卡住进程：\n  "
            + "\n  ".join(offenders),
        )

    def test_no_shell_launch_without_it(self):
        """shell 脚本里的 chrome 启动同样要带（防止从 .py 迁到 .sh 时漏掉）。"""
        offenders = []
        for path in _candidate_files():
            if path.suffix != ".sh":
                continue
            try:
                text = path.read_text(encoding="utf-8")
            except (UnicodeDecodeError, OSError):
                continue
            if "headless" not in text:
                continue
            if "--use-mock-keychain" not in text:
                offenders.append(str(path.relative_to(ROOT)))
        self.assertEqual(offenders, [], f"shell 启动点缺少参数：{offenders}")


if __name__ == "__main__":
    unittest.main()
