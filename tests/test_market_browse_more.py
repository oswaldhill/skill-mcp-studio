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


class DefaultListingTest(unittest.TestCase):
    """打开弹窗就该有清单（2026-12-02 用户：「默认就应该有一个清单」）。

    ## 原状

    打开「安装技能」弹窗是**空的** —— 必须自己先想一个关键词才能看到任何东西。
    对「我该装点什么」这个最常见的问题，等于没有答案。

    ## 数据从哪来

    后端 `--market-featured`：多方向词分别查 `npx skills find`、按包名去重、
    按安装量降序。实测 3 个词合并出 17 条（4.6M 到 600K 安装量）。

    ## 为什么不用「npx 空查询」

    `npx skills find ""` 只打印帮助文本，不列榜单。而 skills.sh 首页虽有排行，
    但没有公开 JSON API —— 爬 HTML 会在改版后静默返回空。
    多词合并只依赖同一个稳定接口。
    """

    @classmethod
    def setUpClass(cls):
        cls.src = _src()

    def test_backend_featured_endpoint_exists(self):
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        self.assertIn('"--market-featured"', parser)

        market = (ROOT / "core" / "skill_market.py").read_text(encoding="utf-8")
        self.assertIn("def featured(", market, "缺少 featured() 实现")
        self.assertIn("FEATURED_QUERIES", market, "缺少取样词表")

    def test_featured_merges_and_dedupes(self):
        """多词结果必须按包名去重，否则同一技能会出现多次。"""
        market = (ROOT / "core" / "skill_market.py").read_text(encoding="utf-8")
        fn_start = market.index("def featured(")
        body = market[fn_start:fn_start + 2000]
        self.assertIn("merged", body, "应有合并容器")
        self.assertIn("pkg", body, "应按包名去重")

    def test_featured_sorts_by_installs(self):
        """必须按安装量降序 —— 清单的意义就是「哪些最受欢迎」。"""
        market = (ROOT / "core" / "skill_market.py").read_text(encoding="utf-8")
        fn_start = market.index("def featured(")
        body = market[fn_start:fn_start + 2000]
        self.assertIn("_installs_value", body)
        self.assertIn("reverse=True", body, "应降序排列")

    def test_installs_value_parses_suffixes(self):
        """`12.7M installs` 要能转成 12700000，否则排序失效。"""
        sys.path.insert(0, str(ROOT / "core"))
        from skill_market import _installs_value

        self.assertEqual(_installs_value("1.5M installs"), 1_500_000)
        self.assertEqual(_installs_value("517K installs"), 517_000)
        self.assertEqual(_installs_value("500 installs"), 500)
        # 解析失败返回 0，不抛错（排序是展示增强）
        self.assertEqual(_installs_value("garbage"), 0.0)
        self.assertEqual(_installs_value(None), 0.0)

    def test_panel_loads_listing_on_open(self):
        """打开弹窗必须触发清单加载，而不是留空。"""
        fn = extract_function(self.src, "toggleMarketPanel")
        self.assertIn("loadMarketFeatured", fn,
                      "打开弹窗时应加载默认清单")

    def test_listing_not_refetched_on_every_open(self):
        """已有结果时不该重复联网 —— 关掉再开通常只想看刚才的结果。"""
        fn = extract_function(self.src, "toggleMarketPanel")
        self.assertIn("MARKET_VIEW.rows.length", fn,
                      "应判断是否已有结果，避免重复请求")

    def test_listing_has_explicit_loading_text(self):
        """加载中要给明确文案，不是空转的骨架。

        该请求约 3 到 5 秒，空骨架会让人以为卡住。
        """
        # 2026-12-04 i18n：文案进字典（market.loadingFeatured）。
        # 同时**必须有骨架** —— 光有文案没有占位会让布局在数据到达时跳变。
        fn = extract_function(self.src, "loadMarketFeatured")
        self.assertIn("market.loadingFeatured", fn)
        self.assertIn("marketSkeleton(", fn,
                      "加载态要有骨架占位，否则数据到达时整页跳变")


class DescriptionEnrichmentTest(unittest.TestCase):
    """市场清单必须有技能描述（2026-12-02 用户：「这个技能是干嘛的？」）。

    ## 数据缺口

    `npx skills find` 的输出**只有**包名 / 安装量 / URL，没有描述。
    而「这技能干嘛的」恰恰是决定装不装的第一依据。

    描述存在于 skills.sh 详情页的 `<meta name="description">` 里
    （与仓库 SKILL.md 的 frontmatter 同源）。实测 3 条并发约 2.3 秒。

    ## 踩过的坑

    第一版 `_url_to_slug` 用了 `urlsplit` 但**忘了 import**，异常被
    `except (OSError, ValueError)` 之外的 `NameError` 穿透后被上层吞掉，
    于是 17 条**全部静默返回空描述**。表面看是「这些技能没有描述」，
    实际是代码坏了 —— 与 2026-11-30「检查更新 0/0」同类的失败伪装成空。
    """

    @classmethod
    def setUpClass(cls):
        cls.market = (ROOT / "core" / "skill_market.py").read_text(encoding="utf-8")

    def test_enrich_function_exists(self):
        self.assertIn("def enrich_descriptions(", self.market)

    def test_featured_calls_enrich(self):
        start = self.market.index("def featured(")
        body = self.market[start:start + 2500]
        self.assertIn("enrich_descriptions", body,
                      "featured() 必须补描述，否则清单只有包名")

    def test_urlsplit_is_imported(self):
        """`urlsplit` 必须真的导入 —— 缺它会让描述静默全空。"""
        self.assertIn("from urllib.parse import urlsplit", self.market)

    def test_uses_cache_to_avoid_refetch(self):
        self.assertIn("_DESC_CACHE_RELPATH", self.market)
        self.assertIn("_DESC_CACHE_TTL", self.market)

    def test_failure_yields_empty_not_placeholder(self):
        """抓不到就留空，不能编「暂无描述」这类占位文案冒充内容。"""
        start = self.market.index("def _fetch_one_description(")
        body = self.market[start:start + 1600]
        self.assertIn('return ""', body, "失败应返回空串")
        # 只查**非注释行**：注释里可以讨论「不用占位文案」这件事本身。
        code_lines = [
            ln for ln in body.splitlines()
            if not ln.lstrip().startswith(("*", "#", "//"))
        ]
        code = "\n".join(code_lines)
        for fake in ("暂无描述", "No description available", "无描述"):
            self.assertNotIn(fake, code, f"不得用占位文案：{fake}")

    def test_returns_new_rows(self):
        """应返回新列表，不原地改传入对象。"""
        start = self.market.index("def enrich_descriptions(")
        body = self.market[start:start + 2000]
        self.assertIn("[dict(r) for r in rows", body,
                      "应复制每行，避免污染调用方数据")

    def test_frontend_renders_description(self):
        """描述必须渲染出来。

        2026-12-02 卡片化后，描述由 `marketCard` 的 `.mcard-desc` 承载
        （两行截断 + title 看全文），不再是列表的 `.list-meta`。
        """
        src = _src()
        paint = extract_function(src, "paintMarketResults")
        self.assertIn("r.description", paint, "前端应读取 description")
        self.assertIn('desc: desc ||', paint, "应把描述传给卡片")
        card = extract_function(src, "marketCard")
        self.assertIn("mcard-desc", card, "卡片应有描述区")
        self.assertIn("title=", card, "描述应带 title 看全文")

    def test_description_is_single_line(self):
        """长描述必须单行省略 —— 否则一屏只看得到四五条。"""
        src = _src()
        self.assertRegex(
            src, r"\.market-results \.list-meta \{[^}]*white-space: nowrap",
            "描述应单行截断")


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
