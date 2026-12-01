"""README 规模数字必须与代码一致（评审「文档不一致」项的护栏）。

## 为什么需要（2026-11-30 评审）

`README.md` 里四处规模数字全部过期，且**没有任何测试守住**：

| 位置 | 声称 | 实际 |
|---|---|---|
| 完整 CLI 参数 | 138 | 195 |
| core 领域模块 | 75 | 77 |
| tests 文件数 | 136 | 145 |
| 「七页」管理台 | 七页 | 侧栏 6 页（容器 7 个） |

手写数字必然过期，这不是疏忽而是结构性必然。修法不是「改成本次的实际值」
（那还会再过期），而是**让数字由 `tools/sync_readme_stats.py` 从代码里算**，
本文件把「算出来的」与「README 里写的」绑在一起。

## 覆盖

1. `--check` 通过（五项全部一致）
2. README 里确实用标记而非裸数字（防止有人改回硬编码）
3. 统计口径本身正确（例如侧栏页面数取自 `data-page`，不是凭印象）
"""

from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT))

import sync_readme_stats  # noqa: E402


class ReadmeStatsInSyncTest(unittest.TestCase):
    def test_all_markers_match_code(self):
        """五项统计必须全部与代码一致。"""
        code = sync_readme_stats.main(["--check"])
        self.assertEqual(
            code, 0,
            "README 规模数字与代码不一致 —— 运行 "
            "`python3 tools/sync_readme_stats.py --fix` 更新",
        )

    def test_markers_present_for_every_metric(self):
        text = (ROOT / "README.md").read_text(encoding="utf-8")
        found = set(re.findall(r"<!--stats:([a-z-]+)-->", text))
        expected = set(sync_readme_stats.METRICS)
        self.assertEqual(
            found, expected,
            f"README 统计标记不完整：缺 {sorted(expected - found)}，"
            f"多 {sorted(found - expected)}",
        )

    def test_no_bare_hardcoded_sizes(self):
        """防止改回硬编码：这些旧数字不应再作为裸文本出现。"""
        text = (ROOT / "README.md").read_text(encoding="utf-8")
        # 去掉标记内容后再找，避免把 <!--stats:x-->138<!--/stats--> 误判
        stripped = re.sub(r"<!--stats:[a-z-]+-->.*?<!--/stats-->", "", text, flags=re.S)
        for stale in ("138 个", "75 个领域模块", "136 个文件", "七页管理台"):
            self.assertNotIn(
                stale, stripped,
                f"README 仍有硬编码的「{stale}」—— 应改用 <!--stats:*--> 标记",
            )

    def test_metric_semantics(self):
        """统计口径本身要正确（不是碰巧对上一个数）。"""
        # 侧栏页面：data-page 去重，与真实可点击入口一致
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        sidebar = set(re.findall(r'data-page="([a-z]+)"', src))
        self.assertEqual(sync_readme_stats._gui_pages_sidebar(), len(sidebar))
        self.assertIn("overview", sidebar)
        self.assertIn("settings", sidebar)

        # 页面容器总数必须 ≥ 侧栏数（多出来的是跳转页，如 changes）
        containers = set(re.findall(r'id="page-([a-z]+)"', src))
        self.assertGreaterEqual(
            sync_readme_stats._gui_pages_total(), len(sidebar),
            "容器数不应少于侧栏入口数",
        )
        self.assertEqual(containers - sidebar, {"changes"},
                         f"跳转页集合变了：{containers - sidebar}")

        # core 模块数 = *.py 文件数
        self.assertEqual(
            sync_readme_stats._core_modules(),
            len(list((ROOT / "core").glob("*.py"))),
        )


if __name__ == "__main__":
    unittest.main()
