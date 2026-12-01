"""`core/checker.check_path` 的符号链接判定回归测试。

## 为什么需要（2026-11-30 评审 S1）

`check_path` 判断「客户端 Skills 目录是否正确软链到统一目录」时，只对链接
做了 `realpath`，对统一目录只做了 `normpath(expanduser(...))`。两侧口径
不一致，导致**正确链接被判成 `wrong_link`**：

    realpath(link)   = /private/var/.../unify
    expanded_unified =      /var/.../unify      ← 永不相等

macOS 上 `/tmp` 恒为 `/private/tmp`、`/var` 恒为 `/private/var`，因此只要统一
目录在临时卷（或用 `tempfile` 建的目录）下就必然触发。

## 为什么这不是「只是判错」

下游 `fixer.py` 对 `wrong_link` 的处理是：

    if os.path.islink(expanded_path):
        os.unlink(expanded_path)        # 直接拆掉

而且 `backup_path` 只在 `real_dir` 分支填写 —— `wrong_link` 路径**没有备份**。
所以一次误判 = 拆掉一个本来正确的链接再重建。

本文件钉住的是「判定口径必须两侧一致」，与具体实现（samefile / 双 realpath）无关。
"""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from checker import check_path  # noqa: E402


class SymlinkVerdictTest(unittest.TestCase):
    def setUp(self):
        # 用 tempfile 是刻意的：macOS 上它会落在 /var/folders/...，而 realpath
        # 会解析成 /private/var/...，正好复现口径不一致。
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def test_correct_link_under_symlinked_tmp_is_correct(self):
        """核心回归：链接与统一目录指向同一处，必须判 correct。"""
        unified = self.tmp / "unify"
        unified.mkdir()
        link = self.tmp / "client-skills"
        os.symlink(str(unified), str(link))

        result = check_path(str(link), str(unified), {}, {})

        self.assertEqual(
            result["status"], "correct",
            "正确链接被判成 "
            f"{result['status']} —— 两侧路径规范口径不一致（S1 回归）",
        )

    def test_correct_link_via_relative_symlink(self):
        unified = self.tmp / "unify"
        unified.mkdir()
        client = self.tmp / "client"
        client.mkdir()
        link = client / "skills"
        os.symlink("../unify", str(link))

        result = check_path(str(link), str(unified), {}, {})
        self.assertEqual(result["status"], "correct")

    def test_link_to_other_dir_is_wrong_link(self):
        """真的指错时要如实报 wrong_link（不能为了修 S1 一律放行）。"""
        unified = self.tmp / "unify"
        unified.mkdir()
        other = self.tmp / "other"
        other.mkdir()
        link = self.tmp / "client-skills"
        os.symlink(str(other), str(link))

        result = check_path(str(link), str(unified), {}, {})
        self.assertEqual(result["status"], "wrong_link")

    def test_broken_link_is_not_correct(self):
        unified = self.tmp / "unify"
        unified.mkdir()
        link = self.tmp / "client-skills"
        os.symlink(str(self.tmp / "gone"), str(link))

        result = check_path(str(link), str(unified), {}, {})
        self.assertNotEqual(
            result["status"], "correct",
            "悬空链接不得判为 correct（目标目录并不存在）",
        )

    def test_real_dir_is_real_dir(self):
        real = self.tmp / "client-skills"
        real.mkdir()
        unified = self.tmp / "unify"
        unified.mkdir()

        result = check_path(str(real), str(unified), {}, {})
        self.assertEqual(result["status"], "real_dir")

    def test_tilde_in_unified_is_expanded(self):
        """`~` 必须展开，否则永远判 wrong_link。

        不依赖临时目录恰好在 HOME 下：直接在 HOME 里建一个唯一子目录，
        保证任何环境都能跑（skip 会污染 CI 的 skipped 基线）。
        """
        home = os.path.expanduser("~")
        unique = f".sms-test-{os.getpid()}-tilde"
        unified = Path(home) / unique
        unified.mkdir(exist_ok=True)
        link = self.tmp / "client-skills"
        os.symlink(str(unified), str(link))
        try:
            result = check_path(str(link), "~/" + unique, {}, {})
            self.assertEqual(result["status"], "correct")
        finally:
            unified.rmdir()


if __name__ == "__main__":
    unittest.main()
