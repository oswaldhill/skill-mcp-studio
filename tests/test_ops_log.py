"""操作日志（`core/ops_log.py`）的护栏。

## 为什么值得测

它不是业务逻辑，却是**唯一**能回答「昨晚那次修复到底做了什么」的东西：
GUI 的写操作链路只把决策点追加到这个文件，出问题时人全靠它复盘。

因此它的两个性质必须钉死：

1. **事件名必须落盘**。2026-11-29 补测发现它**从来没写过**：函数收下 `event`
   却只把 `**fields` 序列化，2MB 真实日志里每行都是
   `{"wanted": ..., "total": ...}`，无法区分 `fix_mcp_end` 与
   `fix_skills_match`，日志失去排查价值。本文件的用例锁住 `evt` 字段。
2. **写失败绝不阻断主流程**。日志是辅助，磁盘满 / 目录不可写时只能静默返回
   None —— 若它抛异常，会让「修复成功但日志写不了」变成「修复看起来失败」。

同时覆盖 `format_record`（前端「查看详情」用它渲染一行）。
"""

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
CORE = ROOT / "core"
sys.path.insert(0, str(CORE))

import _bundle  # noqa: E402
import ops_log  # noqa: E402


class OpsLogRecordTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.log = os.path.join(self._tmp.name, "operations.log")
        self._orig = ops_log._log_path
        ops_log._log_path = lambda: self.log

    def tearDown(self):
        ops_log._log_path = self._orig
        self._tmp.cleanup()

    def _lines(self):
        with open(self.log, encoding="utf-8") as fh:
            return [json.loads(ln) for ln in fh if ln.strip()]

    def test_event_name_is_persisted(self):
        """事件名必须以 `evt` 落盘 —— 否则日志无法按操作类型辨识。"""
        ops_log.ops_log("fix_mcp_begin", client="VS Code")
        rec = self._lines()[0]
        self.assertIn("evt", rec, "日志缺少 evt 字段：event 参数被丢弃了")
        self.assertEqual(rec["evt"], "fix_mcp_begin")

    def test_event_comes_first_for_scanability(self):
        """`evt` 放在首个键：人肉 tail 日志时先看到「这是什么操作」。"""
        ops_log.ops_log("fix_skills_match", to_fix=2)
        raw = Path(self.log).read_text(encoding="utf-8").strip()
        self.assertTrue(raw.startswith('{"evt":'), f"evt 不在首位: {raw[:40]}")

    def test_none_fields_are_dropped(self):
        """值为 None 的字段不落盘 —— 避免日志里全是 `"client": null` 噪声。"""
        ops_log.ops_log("fix_mcp_skip", client=None, name="Cursor")
        rec = self._lines()[0]
        self.assertNotIn("client", rec)
        self.assertEqual(rec["name"], "Cursor")

    def test_timestamp_present_and_overridable(self):
        """默认补时间戳；显式传入的 `t` 优先（便于回放/测试）。"""
        ops_log.ops_log("evt_a")
        self.assertRegex(self._lines()[0]["t"], r"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$")

        ops_log.ops_log("evt_b", t="2026-01-01 00:00:00")
        self.assertEqual(self._lines()[1]["t"], "2026-01-01 00:00:00")

    def test_appends_one_json_per_line(self):
        """逐条追加、每行一个 JSON —— 便于 grep 与按行 tail。"""
        for i in range(3):
            ops_log.ops_log("evt_x", n=i)
        lines = [ln for ln in Path(self.log).read_text(encoding="utf-8").splitlines() if ln]
        self.assertEqual(len(lines), 3)
        self.assertEqual([json.loads(ln)["n"] for ln in lines], [0, 1, 2])

    def test_unserialisable_value_falls_back_to_str(self):
        """无法序列化的值用 str 兜底，而不是抛异常丢掉整条记录。"""
        ops_log.ops_log("evt_obj", path=Path("/tmp/x"))
        rec = self._lines()[0]
        self.assertEqual(rec["path"], "/tmp/x")


class OpsLogFailureTest(unittest.TestCase):
    def test_write_failure_returns_none_without_raising(self):
        """写不进去时返回 None 且**不抛异常** —— 日志绝不允许阻断主流程。"""
        with tempfile.TemporaryDirectory() as tmp:
            # 用一个「父路径是文件」的路径制造必然失败
            blocker = os.path.join(tmp, "blocked")
            Path(blocker).write_text("x", encoding="utf-8")
            target = os.path.join(blocker, "sub", "operations.log")

            orig = ops_log._log_path
            ops_log._log_path = lambda: target
            try:
                result = ops_log.ops_log("evt_fail", a=1)
            finally:
                ops_log._log_path = orig

            self.assertIsNone(result, "写失败应返回 None")


class FormatRecordTest(unittest.TestCase):
    def test_renders_key_value_pairs_on_one_line(self):
        out = ops_log.format_record({"evt": "fix_mcp_end", "total": 3})
        self.assertEqual(out, "evt=fix_mcp_end total=3")

    def test_empty_dict_gives_empty_string(self):
        self.assertEqual(ops_log.format_record({}), "")


class OpsLogPathTest(unittest.TestCase):
    def test_source_mode_uses_repo_data_dir(self):
        with mock.patch.object(_bundle, "is_frozen", return_value=False):
            self.assertEqual(
                Path(ops_log._log_path()),
                ROOT / "data" / "operations.log",
            )

    def test_frozen_mode_uses_user_data_dir(self):
        """打包后不得写进已签名的 App 包，否则会破坏 codesign。"""
        with tempfile.TemporaryDirectory() as tmp:
            user_data = Path(tmp) / "user-data"
            with (
                mock.patch.object(_bundle, "is_frozen", return_value=True),
                mock.patch.object(_bundle, "_app_data_root", return_value=user_data),
            ):
                path = Path(ops_log._log_path())
                written = ops_log.ops_log("evt_frozen", ok=True)

            self.assertEqual(path, user_data / "operations.log")
            self.assertEqual(Path(written), path)
            self.assertTrue(path.is_file())
            self.assertNotIn(Path(ops_log.__file__).resolve().parents[1], path.parents)


if __name__ == "__main__":
    unittest.main()
