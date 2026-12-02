"""市场浏览的「快捷方向」与「就地配置源」（2026-12-02）。

## 两件事

### ① 为什么不做「全局排行」

用户问能否直接看 GitHub / skills.sh 的技能排行。实测：

| 方式 | 结果 |
|---|---|
| `npx skills find ""`（空查询） | 只返回帮助文本，不列榜单 |
| `curl https://skills.sh/` | 首页**确实是**排行页（含每周安装量） |
| skills.sh 公开 JSON API | **不存在**（`/api/trpc/*` 返回 HTML） |

所以只能爬 HTML。而爬取的问题不在「能不能写」，在于**失效方式**：
站点改版后选择器匹配不到，代码会**静默返回空列表** —— 用户看到「没有技能」，
而不是「排行坏了」。这是最难排查的一类故障，与 2026-11-30 那次
「检查更新显示 0/0」的根因同类（失败被伪装成正常空态）。

折中：给一组常用方向词，点一下 = 搜索 + 自动按安装量排序。
效果接近浏览热门，且只依赖 `npx skills find` 这一个稳定接口。

### ② 市场源就地配置

原来只在设置页能配（`market-sources-body`）。但「装什么」的地方才最需要
知道「从哪装」。现在安装技能弹窗里也有入口，两处共用同一份数据与渲染函数。
"""

from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from tests._js_fn import extract_function  # noqa: E402

HTML = ROOT / "gui" / "dashboard.html"


def _src() -> str:
    return HTML.read_text(encoding="utf-8")


def _market_dialog() -> str:
    src = _src()
    start = src.index('<dialog id="market-panel"')
    return src[start:src.index('</dialog>', start)]


class QuickBrowseTest(unittest.TestCase):
    def test_quick_words_exist(self):
        """弹窗里必须有方向词快捷入口。"""
        dlg = _market_dialog()
        words = re.findall(r'data-action="market-quick" data-q="([^"]+)"', dlg)
        self.assertGreaterEqual(len(words), 4, f"快捷词太少：{words}")
        for w in words:
            self.assertTrue(w.strip(), "快捷词不得为空")

    def test_quick_click_sets_query_and_sorts_by_installs(self):
        """点方向词必须同时「填关键词」和「按安装量排序」。

        只填关键词不切排序，用户看到的仍是默认顺序，「浏览热门」的意图落空。
        """
        fn = extract_function(_src(), "runMarketQuick")
        self.assertIn('input.value = q', fn, "应把方向词填进搜索框")
        self.assertIn('setMarketSort("installs")', fn,
                      "快捷浏览应强制按安装量排序")
        self.assertIn("runMarketSearch", fn, "应触发搜索")

    def test_no_scraping_of_external_site(self):
        """不得出现对 skills.sh 的 HTML 爬取。

        爬取一旦失效会静默返回空，比没有这个功能更糟。
        """
        src = _src()
        for pat in ("curl", "skills.sh/", "fetch(\"https://skills.sh"):
            self.assertNotIn(pat, src,
                             f"前端不应直接请求外部站点（{pat}）")


class InlineSourcesTest(unittest.TestCase):
    def test_dialog_has_sources_container(self):
        dlg = _market_dialog()
        self.assertIn('id="market-sources-inline"', dlg,
                      "安装弹窗里应有市场源容器")

    def test_sources_button_exists(self):
        dlg = _market_dialog()
        self.assertIn('data-action="market-sources-toggle"', dlg)
        self.assertIn('aria-expanded', dlg, "切换按钮应声明展开状态")

    def test_render_functions_take_target_id(self):
        """渲染函数必须参数化，否则两个容器只有一个能渲染。"""
        src = _src()
        for name in ("loadMarketSources", "renderMarketSources",
                     "bindMarketSourcesActions"):
            fn = extract_function(src, name)
            self.assertIn("targetId", fn,
                          f"{name} 未参数化，无法渲染到第二个容器")

    def test_both_containers_share_one_cache(self):
        """两处共用 `_marketSourcesData`，不各拉一次 CLI。"""
        src = _src()
        fn = extract_function(src, "loadMarketSources")
        self.assertIn("_marketSourcesData", fn)


if __name__ == "__main__":
    unittest.main()
