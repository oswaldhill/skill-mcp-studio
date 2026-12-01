"""市场面板浏览能力（2026-12-01 新增）：筛选 / 排序 / 已装状态。

## 背景

原市场面板只有一个搜索框 + 结果列表。结果有几十条时，用户真正关心的是
「哪些我还没装」「哪些最热门」—— 这在纯列表上看不出来。

本轮补：

* **已装标记** —— 按技能的 skill 段比对统一库清单
* **筛选** —— 全部 / 未安装 / 已安装
* **排序** —— 按安装量 / 按名称
* **作者限定** —— `--market-owner` 透传 `npx skills find --owner`
  （skills.sh 无公开 JSON API，这是当前最接近「分类浏览」的可用能力）

## 本文件守什么

* 包名解析：`owner/repo@skill` 要取到 skill 段比对，不能整串比
* 安装量解析：`2.0M installs` → 2e6，排序依赖它
* 作者限定的参数位置正确（不能插错位置导致 npx 报错）
"""

from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from tests._js_fn import extract_function  # noqa: E402


class MarketPackageParseTest(unittest.TestCase):
    """包名 `owner/repo@skill` 的已装比对口径。"""

    @classmethod
    def setUpClass(cls):
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        cls.fn = extract_function(src, "marketIsInstalled")

    def test_compares_skill_segment_not_full_string(self):
        """必须只比 `@` 后的 skill 段 —— 整串比会让「同技能不同 owner」漏判。"""
        self.assertIn("split(\"@\").pop()", self.fn,
                      "应按 @ 取 skill 段比对，而不是整串")
        self.assertIn("SNAP.skills.skills", self.fn,
                      "已装清单应来自快照的 skills.skills")


class MarketInstallsValueTest(unittest.TestCase):
    """安装量文案 → 数值，排序依赖它。"""

    @classmethod
    def setUpClass(cls):
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        cls.fn = extract_function(src, "_marketInstalls")

    def test_handles_k_m_b_suffixes(self):
        for suffix, mult in (("K", 1e3), ("M", 1e6), ("B", 1e9)):
            self.assertIn(f"{suffix}: ", self.fn, f"缺少 {suffix} 倍率")

    def test_falls_back_to_zero(self):
        """解析失败必须返回 0 而不是 NaN —— NaN 会让 sort 结果不确定。"""
        self.assertIn("return 0", self.fn)


class MarketOwnerParamTest(unittest.TestCase):
    """`--market-owner` 的参数位置必须正确。"""

    def test_owner_inserted_before_format_flag(self):
        """splice(4, 0, ...) 要插在 `--format` 之前，否则 npx 解析出错。"""
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        fn = extract_function(src, "runMarketSearch")
        self.assertIn("--market-owner", fn, "搜索应支持作者限定")
        self.assertRegex(fn, r"args\.splice\(4, 0, \"--market-owner\", owner\)",
                         "owner 必须插在 --format 之前")

    def test_backend_accepts_owner(self):
        """CLI 侧必须真的支持这个参数，否则前端传了也没用。"""
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        self.assertIn('"--market-owner"', parser)

        handler = (ROOT / "core" / "cli_handlers_market.py").read_text(encoding="utf-8")
        # 用宽松匹配：源码里是 `search(args.market_query,` + 换行 + `owner=...`
        self.assertRegex(handler, r"search\(args\.market_query,\s+owner=",
                         "handler 应把 owner 透传给 search()")


class MarketFilterStateTest(unittest.TestCase):
    """筛选/排序按钮与状态字段的一致性。"""

    def test_filter_and_sort_handlers_exist(self):
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        for name in ("setMarketFilter", "setMarketSort", "paintMarketResults"):
            self.assertRegex(src, rf"function {name}\(",
                             f"缺少 {name} —— 筛选/排序按钮会点不动")

    def test_three_filters_two_sorts(self):
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        filters = set(re.findall(r'data-mfilter="(\w+)"', src))
        sorts = set(re.findall(r'data-msort="(\w+)"', src))
        self.assertEqual(filters, {"all", "new", "installed"})
        self.assertEqual(sorts, {"installs", "name"})

    def test_installed_rows_are_not_installable(self):
        """已安装的条目不该再显示「安装」按钮 —— 重复安装会覆盖本地改动。"""
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        fn = extract_function(src, "paintMarketResults")
        self.assertIn("r.installed ? \"\" : \"安装\"", fn,
                      "已装条目应禁用安装按钮")


if __name__ == "__main__":
    unittest.main()
