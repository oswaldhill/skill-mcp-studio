"""`core/file_atomic.py` 的直接单元测试。

## 为什么这个文件必须存在（2026-11-30 评审）

`file_atomic` 是全项目**写安全链的底座** —— 11 个模块通过它落盘配置、端点库、
共享约束、市场源。但评审时 `grep -l 'from file_atomic' tests/*.py` 返回 **0**：
它没有任何直接测试。

后果是可见的：同一个文件里两个真实缺陷存活到了深度评审（S1/S2）：

1. `atomic_write` 用 `os.replace()` 直接覆盖路径，**不跟随符号链接** ——
   链接被替换成普通文件，真实目标保持旧内容。本项目自身就用 symlink 管理
   Skills，用户也可能用 dotfiles 共享配置，一次写入就静默切断共享关系。
2. `restore_backup` 通过 `atomic_write` 写回，继承同一问题。

本文件把这些**行为契约**钉住，而不是断言源码长什么样。

## 覆盖的契约

- 写入内容正确、权限正确
- 写入是原子的（失败不留半截文件、不破坏原文件）
- **符号链接：写到链接指向的真实文件，链接本身保留**
- 备份路径唯一（同秒两次不撞名）
- 还原走同一条安全路径
"""

from __future__ import annotations

import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from file_atomic import atomic_write, backup_path, restore_backup  # noqa: E402


class AtomicWriteTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def test_writes_content(self):
        target = self.tmp / "cfg.json"
        atomic_write(str(target), '{"a": 1}', 0o600)
        self.assertEqual(target.read_text(encoding="utf-8"), '{"a": 1}')

    def test_applies_mode(self):
        target = self.tmp / "cfg.json"
        atomic_write(str(target), "x", 0o600)
        got = stat.S_IMODE(os.stat(target).st_mode)
        self.assertEqual(got, 0o600, f"权限应为 0600，实际 {oct(got)}")

    def test_overwrites_existing(self):
        target = self.tmp / "cfg.json"
        target.write_text("old", encoding="utf-8")
        atomic_write(str(target), "new", 0o600)
        self.assertEqual(target.read_text(encoding="utf-8"), "new")

    def test_leaves_no_temp_files(self):
        """无论成功与否，目录里不应残留 .tmp 中间文件。"""
        target = self.tmp / "cfg.json"
        atomic_write(str(target), "x", 0o600)
        leftovers = [p.name for p in self.tmp.iterdir() if ".tmp" in p.name]
        self.assertEqual(leftovers, [], f"残留中间文件: {leftovers}")

    def test_creates_file_in_missing_parent_fails_loudly(self):
        """父目录不存在时必须抛错，不能静默成功。"""
        target = self.tmp / "no_such_dir" / "cfg.json"
        with self.assertRaises(OSError):
            atomic_write(str(target), "x", 0o600)

    def test_unicode_content_roundtrip(self):
        target = self.tmp / "cfg.json"
        payload = '{"名称": "技能库", "路径": "~/技能"}'
        atomic_write(str(target), payload, 0o600)
        self.assertEqual(target.read_text(encoding="utf-8"), payload)


class SymlinkTargetTest(unittest.TestCase):
    """写入符号链接时，必须写进**真实目标**，链接本身保留。

    ## 这是评审 S2 的回归护栏

    修复前实测：

        atomic_write(link) → os.path.islink(link) == False   （链接被吃掉）
                             open(real).read() == "old"      （目标没更新）

    为什么这不只是"理论问题"：本项目「一键合并」把各客户端 Skills 目录软链到
    同一仓库；用户也可能用 dotfiles 把 mcp.json 做成共享链接。此时一次
    `--fix-mcp` 会让链接变成普通文件，其他读到该链接的客户端拿不到新配置。
    """

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def test_write_through_symlink_updates_target(self):
        real = self.tmp / "real.json"
        real.write_text('{"old": 1}', encoding="utf-8")
        link = self.tmp / "link.json"
        os.symlink(str(real), str(link))

        atomic_write(str(link), '{"new": 2}', 0o600)

        self.assertTrue(
            os.path.islink(link),
            "符号链接被替换成普通文件 —— 写入应跟随链接到真实目标",
        )
        self.assertEqual(
            real.read_text(encoding="utf-8"), '{"new": 2}',
            "真实目标内容未更新 —— 写入落在了链接路径上",
        )
        self.assertEqual(link.read_text(encoding="utf-8"), '{"new": 2}')

    def test_write_through_relative_symlink(self):
        """相对链接（`../real/x.json`）同样要跟随。"""
        sub = self.tmp / "cfg"
        sub.mkdir()
        real = self.tmp / "real.json"
        real.write_text("old", encoding="utf-8")
        link = sub / "link.json"
        os.symlink("../real.json", str(link))

        atomic_write(str(link), "new", 0o600)

        self.assertTrue(os.path.islink(link), "相对符号链接被替换")
        self.assertEqual(real.read_text(encoding="utf-8"), "new")

    def test_dangling_symlink_is_replaced_not_followed(self):
        """指向不存在目标的悬空链接：应写成普通文件（否则无处可写）。"""
        link = self.tmp / "dangling.json"
        os.symlink(str(self.tmp / "gone.json"), str(link))

        atomic_write(str(link), "created", 0o600)

        self.assertFalse(os.path.islink(link), "悬空链接应被替换成普通文件")
        self.assertEqual(link.read_text(encoding="utf-8"), "created")

    def test_symlink_cycle_does_not_hang(self):
        """a -> b -> a 的循环链接不能死循环；应抛错或替换，都要有明确结果。"""
        a = self.tmp / "a.json"
        b = self.tmp / "b.json"
        os.symlink(str(b), str(a))
        os.symlink(str(a), str(b))
        try:
            atomic_write(str(a), "x", 0o600)
        except OSError:
            return  # 明确报错可接受
        # 若未报错，必须真的写成了普通文件
        self.assertFalse(os.path.islink(a))


class BackupPathTest(unittest.TestCase):
    def test_unique_within_same_second(self):
        """同一秒内连续取两次必须不同名 —— cloud_backup 用它命名备份。

        2026-12-01 发现原实现 flaky：它只靠 `%f`（微秒）。实测本机
        `time_ns()` 分辨率粗糙（50 次调用只有 6 个不同值），`%f` 恰好在
        多数情况能凑出唯一值 —— 那是**侥幸**。时钟回拨或分辨率更差的环境下
        会重名，而 `atomic_write` 会**静默覆盖上一份备份**。

        现实现 = 时间戳（可读排序）+ 进程内单调序号（唯一性保证）。
        本用例连跑 50 次；配合 `test_unique_ignores_clock_resolution`
        一起，把「不依赖时钟精度」这个性质钉住。
        """
        names = {backup_path("/x/config.yaml") for _ in range(50)}
        self.assertEqual(len(names), 50, "备份名在同一秒内重复，会静默互相覆盖")

    def test_unique_ignores_clock_resolution(self):
        """即使时间戳完全相同，名字也必须唯一。

        做法：把 `datetime.now` 打桩成固定值 —— 唯一性若仍成立，
        说明它来自序号而不是时钟。
        """
        from datetime import datetime as _dt

        import file_atomic

        fixed = _dt(2026, 12, 1, 10, 0, 0, 0)

        class _FrozenDatetime(_dt):
            @classmethod
            def now(cls, tz=None):
                return fixed

        original = file_atomic.datetime
        file_atomic.datetime = _FrozenDatetime
        try:
            names = {backup_path("/x/config.yaml") for _ in range(20)}
        finally:
            file_atomic.datetime = original

        self.assertEqual(
            len(names), 20,
            "时间戳被冻结时备份名重复 —— 唯一性仍依赖时钟精度（会 flaky）",
        )

    def test_backup_name_keeps_bak_prefix(self):
        """格式变更后，`.bak-` 前缀必须保留 —— 下游过滤器与 gitignore 依赖它。"""
        name = backup_path("/x/SKILL.md").rsplit("/", 1)[-1]
        self.assertIn(".bak-", name, "备份名丢了 .bak- 标记，gitignore 与清扫规则会失效")

    def test_keeps_original_path_as_prefix(self):
        p = backup_path("/x/config.yaml")
        self.assertTrue(p.startswith("/x/config.yaml"), p)


class RestoreBackupTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def test_restores_content_and_mode(self):
        backup = self.tmp / "cfg.yaml.bak-20260101-000000-000000"
        backup.write_text("original: true", encoding="utf-8")
        target = self.tmp / "cfg.yaml"
        target.write_text("modified: true", encoding="utf-8")

        restore_backup(str(backup), str(target), 0o600)

        self.assertEqual(target.read_text(encoding="utf-8"), "original: true")
        got = stat.S_IMODE(os.stat(target).st_mode)
        self.assertEqual(got, 0o600)

    def test_restore_through_symlink_updates_target(self):
        """还原同样必须跟随链接（它内部复用 atomic_write）。"""
        real = self.tmp / "real.yaml"
        real.write_text("modified: true", encoding="utf-8")
        link = self.tmp / "link.yaml"
        os.symlink(str(real), str(link))
        backup = self.tmp / "b.bak"
        backup.write_text("original: true", encoding="utf-8")

        restore_backup(str(backup), str(link), 0o600)

        self.assertTrue(os.path.islink(link), "还原时符号链接被替换")
        self.assertEqual(real.read_text(encoding="utf-8"), "original: true")


if __name__ == "__main__":
    unittest.main()
