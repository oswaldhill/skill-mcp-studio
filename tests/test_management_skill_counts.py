"""技能数量口径：只有「真的是技能」的顶层目录才计入。

## 为什么需要（2026-12-14）

`repo_skill_names()` 的语义是「所有非隐藏子目录都算技能」（决策 D11），前提是
2026-09-04 那次调查的 175/175 目录都带 `SKILL.md`。分类目录出现后这个前提失效：

* `devops/` 只有 `devops/sdlc-review/`，自己既无 `SKILL.md` 也无 `DESCRIPTION.md`
  —— 它是个**分组**，却被计成 1 个顶层技能，而它的子技能又计入嵌套，
  于是同一个技能被数了两次；
* 空目录（只剩 `.DS_Store`）同样会被算成 1 个技能。

真机表现：界面显示 257，实际技能 255（顶层 165 + 嵌套 90），与另一台机器对不上，
用户核对 `ls -d */` 也无法自证。

本文件把口径钉死：顶层算技能，要求它自己有 `SKILL.md`，或它是有描述的分组
（有 `DESCRIPTION.md`，如 `apple/`、`creative/`、`web/`）。
"""

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from management_snapshot import build_management_snapshot  # noqa: E402


def _write(p: Path, text: str = "x") -> None:
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(text, encoding="utf-8")


class SkillCountScopeTest(unittest.TestCase):
    def _snap(self, td: str) -> dict:
        """构造快照，但把系统扫描钉死到临时目录。

        `build_management_snapshot()` 内部走 `run_scan(config_path=...)`，
        它按配置文件路径去扫真实系统，**不读传入的 config dict**。
        不 mock 的话，测试会拿本机真实技能库当输入（实测 166 个），
        断言就完全测不到我们关心的口径。
        """
        fake = {"unified_dir": td, "results": [], "summary": {}}
        with mock.patch("management_snapshot.run_scan", return_value=fake):
            return build_management_snapshot(
                {"unified_skills_dir": td, "mcp_tools": [], "tools": []}
            )

    def _counts(self, td: str) -> dict:
        return self._snap(td)["skills"]["skill_counts"]

    def test_group_dir_without_marker_not_counted_as_skill(self):
        """既无 SKILL.md 也无 DESCRIPTION.md 的目录是容器，不算顶层技能。

        这正是 `devops/` 的情形：它只在子目录里放技能，自己不是技能。
        """
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _write(root / "real-skill" / "SKILL.md")
            _write(root / "group" / "DESCRIPTION.md")
            _write(root / "group" / "sub" / "SKILL.md")
            _write(root / "container" / "inner" / "SKILL.md")

            counts = self._counts(td)

            self.assertEqual(
                counts["top_level"], 2,
                "顶层应只算 real-skill（有 SKILL.md）与 group（有 DESCRIPTION.md）；"
                "container 两者都没有，是容器，不该计入",
            )
            self.assertEqual(
                counts["nested"], 2,
                "group/sub 与 container/inner 各算 1 个嵌套技能",
            )
            self.assertEqual(
                counts["total"], 4,
                "total = 顶层技能 + 嵌套技能",
            )

    def test_empty_dir_not_counted(self):
        """空目录（真实场景里只剩 .DS_Store）不该被算成技能。"""
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _write(root / "only-skill" / "SKILL.md")
            (root / "empty-dir").mkdir()

            counts = self._counts(td)

            self.assertEqual(counts["top_level"], 1, "空目录不是技能")
            self.assertEqual(counts["total"], 1)

    def test_skills_array_stays_complete(self):
        """`skills` 数组保持完整 —— 前端要靠它渲染嵌套分组。

        只修「数量」这一层，不要把容器目录从数组里删掉，否则
        `skill_nesting` 里以它为键的分组会渲染不出来。
        """
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _write(root / "group" / "DESCRIPTION.md")
            _write(root / "group" / "sub" / "SKILL.md")
            _write(root / "container" / "inner" / "SKILL.md")

            names = set(self._snap(td)["skills"]["skills"])

            self.assertIn("container", names, "容器目录仍需留在 skills 数组里")
            self.assertEqual(self._counts(td)["top_level"], 1)


if __name__ == "__main__":
    unittest.main()
