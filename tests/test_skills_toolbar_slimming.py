"""Skills 页工具栏精简（2026-12-02）。

## 为什么精简

原来页头平铺 **8 个按钮**：只读查看（来源视图/使用分析）、安装（市场/GitHub）、
写操作（修复链接）混排，没有视觉优先级，也挤占了表格宽度（真机 1280 下
表格只剩约 970px）。

## 精简后的结构

| 位置 | 内容 |
|---|---|
| 页头（5 个，日常） | 来源视图 · 从 GitHub 安装 · 技能市场 · 刷新技能 · 检查更新 · 更多 |
| 页头（条件） | 一键升级 —— **仅在确有可升级技能时出现** |
| 「更多」弹层（3 项） | 使用分析 · （分隔）· 修复链接 |

## 必须守住的约束

`tests/test_dashboard_github_install.py::ToolbarPriorityTest` 记录了真实事故：
用户窗口约 770px 宽，工具栏换行时排在后面的按钮「视觉上消失」，
于是「从 GitHub 安装」长期没人发现。所以**主操作必须排最前**，
不能因为精简把它们挪到后面或塞进弹层。
"""

from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from tests._gui_source import page_source  # noqa: E402
from tests._js_fn import extract_function  # noqa: E402

HTML = ROOT / "gui" / "dashboard.html"


def _src() -> str:
    return page_source()


def _section() -> str:
    m = re.search(r'<section id="page-skills".*?</section>', _src(), re.S)
    assert m, "找不到 page-skills"
    return m.group(0)


class ToolbarSlimmingTest(unittest.TestCase):
    def test_header_has_at_most_seven_declared_actions(self):
        """页头声明的按钮不超过 7 个（原来 8 个）。

        其中「一键升级」默认带 `hidden`，日常实际可见 6 个。
        超过 7 就意味着又回到「一屏全是按钮」的状态。
        """
        head = _section().split('id="skills-summary"')[0]
        actions = re.findall(r'data-action="([^"]+)"', head)
        self.assertLessEqual(
            len(actions), 7,
            f"页头按钮回到 {len(actions)} 个：{actions}",
        )
        # 一键升级必须默认隐藏（由 syncUpgradeAllButton 控制）
        self.assertRegex(
            head, r'id="skill-upgrade-all-btn"[^>]*class="[^"]*hidden|class="[^"]*hidden[^"]*"[^>]*id="skill-upgrade-all-btn"',
            "「一键升级」应默认隐藏，仅在确有更新时出现",
        )

    def test_primary_actions_still_first(self):
        """来源视图与安装入口必须排最前（770px 窗口下换行会被忽略）。

        2026-12-02：「从 GitHub 安装」并入「技能市场」成为单个「安装技能」，
        action 名仍是 `open-market`。
        """
        head = _section().split('id="skills-summary"')[0]
        actions = re.findall(r'data-action="([^"]+)"', head)
        self.assertEqual(actions[:2], ["open-provenance", "open-market"],
                         f"主操作顺序被改了：{actions[:3]}")

    def test_more_menu_holds_low_frequency_entries(self):
        """低频入口在「更多」弹层里，而不是消失。"""
        menu = extract_function(_src(), "toggleSkillsMoreMenu")
        for a in ("open-insight", "merge"):
            self.assertIn(f'data-action="{a}"', menu, f"弹层里缺少 {a}")

    def test_more_menu_groups_readonly_and_write(self):
        """只读与写操作之间必须有分隔线（修复链接会重写客户端链接，不该挨着只读项）。"""
        menu = extract_function(_src(), "toggleSkillsMoreMenu")
        self.assertIn("pm-sep", menu, "缺少分组分隔线")

    def test_upgrade_button_only_shows_when_needed(self):
        """一键升级是写操作且低频 —— 没有可升级项时不该占位。"""
        js = _src()
        fn = extract_function(js, "syncUpgradeAllButton")
        self.assertIn('classList.toggle("hidden"', fn,
                      "应按有无更新切换可见性")
        self.assertIn("outdated", fn, "判据应是 state === 'outdated'")

    def test_upgrade_sync_called_after_check(self):
        """检查更新完成后必须重新求值，否则按钮不会出现。"""
        js = _src()
        # 在 runSkillCheckUpdates 里应有 syncUpgradeAllButton 调用
        idx = js.index("async function runSkillCheckUpdates")
        tail = js[idx:idx + 4000]
        self.assertIn("syncUpgradeAllButton()", tail,
                      "检查更新后未同步「一键升级」可见性")


if __name__ == "__main__":
    unittest.main()
