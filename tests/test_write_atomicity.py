"""写安全链的原子性回归测试（评审 S3 / M6）。

## 为什么集中在一个文件

`discovered_tools.yaml` 与 `data/last_snapshot.yaml` 两个文件各有两条写路径，
此前策略不一致：

| 文件 | 原子写路径 | 非原子写路径 |
|---|---|---|
| `discovered_tools.yaml` | `config_store._atomic_write` | **`scanner.save_discovered_tools`** |
| `last_snapshot.yaml` | —（不存在） | **`snapshot_diff.save_last_snapshot`** |

非原子路径的失效方式是**静默**的：

- `discovered_tools.yaml` 半截 → `load_discovered_tools` 的 `except` 返回 `[]`
  → 全部自动发现的客户端配置消失，无提示
- `last_snapshot.yaml` 半截 → `load_last_snapshot` 返回 `None`
  → 调用方判 `is_first=True`、`has_changes=False` → 所有待通知变更被丢弃

本文件钉住的是「写入必须要么全成、要么全不成」，与具体实现无关。
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))


class SaveDiscoveredToolsAtomicTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.target = self.tmp / "discovered_tools.yaml"

    def tearDown(self):
        self._tmp.cleanup()

    def test_writes_via_atomic_write(self):
        """必须走 file_atomic.atomic_write —— 这是「策略一致」的直接判据。"""
        import scanner
        from file_atomic import atomic_write as real_atomic

        calls = []

        def spy(path, content, mode):
            calls.append((path, mode))
            return real_atomic(path, content, mode)

        with mock.patch("file_atomic.atomic_write", side_effect=spy):
            with mock.patch.object(scanner, "DISCOVERED_FILE", str(self.target)):
                scanner.save_discovered_tools([{"name": "cursor", "path": "/x"}])

        self.assertTrue(calls, "save_discovered_tools 未使用 atomic_write（S3 回归）")
        self.assertEqual(calls[-1][1], 0o600, "写入权限应为 0600")
        self.assertIn("cursor", self.target.read_text(encoding="utf-8"))

    def test_write_failure_leaves_previous_content_intact(self):
        """写失败不能破坏已有文件（原子写的核心保证）。"""
        import scanner

        self.target.write_text("旧内容: true\n", encoding="utf-8")

        with mock.patch.object(scanner, "DISCOVERED_FILE", str(self.target)):
            with mock.patch("file_atomic.atomic_write",
                            side_effect=OSError("磁盘满")):
                with self.assertRaises(OSError):
                    scanner.save_discovered_tools([{"name": "x"}])

        self.assertEqual(
            self.target.read_text(encoding="utf-8"), "旧内容: true\n",
            "写入失败后原文件被破坏 —— 用户数据丢失",
        )


class SaveLastSnapshotAtomicTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.target = self.tmp / "last_snapshot.yaml"

    def tearDown(self):
        self._tmp.cleanup()

    def test_writes_via_atomic_write(self):
        import snapshot_diff
        from file_atomic import atomic_write as real_atomic

        calls = []

        def spy(path, content, mode):
            calls.append(path)
            return real_atomic(path, content, mode)

        with mock.patch("file_atomic.atomic_write", side_effect=spy):
            with mock.patch.object(snapshot_diff, "LAST_SNAPSHOT_PATH", str(self.target)):
                snapshot_diff.save_last_snapshot({"agents": [], "mcp": {}})

        self.assertTrue(calls, "save_last_snapshot 未使用 atomic_write（M6 回归）")

    def test_corrupt_snapshot_is_reported_not_silent(self):
        """损坏的快照必须产生可观测信号，不能与「首次运行」混为一谈。"""
        import snapshot_diff

        self.target.write_text("不是合法的: [\n  yaml", encoding="utf-8")
        with mock.patch.object(snapshot_diff, "LAST_SNAPSHOT_PATH", str(self.target)):
            import io
            captured = io.StringIO()
            with mock.patch("sys.stderr", captured):
                result = snapshot_diff.load_last_snapshot()

        self.assertIsNone(result, "损坏快照应返回 None")
        self.assertIn(
            "无法解析", captured.getvalue(),
            "快照损坏被静默吞掉 —— 「损坏」与「首次运行」将无法区分（M6）",
        )

    def test_missing_snapshot_is_silent(self):
        """文件不存在是正常首次运行，不应打警告。"""
        import snapshot_diff

        missing = self.tmp / "nope.yaml"
        with mock.patch.object(snapshot_diff, "LAST_SNAPSHOT_PATH", str(missing)):
            import io
            captured = io.StringIO()
            with mock.patch("sys.stderr", captured):
                result = snapshot_diff.load_last_snapshot()

        self.assertIsNone(result)
        self.assertEqual(captured.getvalue(), "", "首次运行不应产生警告噪音")


if __name__ == "__main__":
    unittest.main()
