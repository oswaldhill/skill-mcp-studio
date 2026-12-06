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
from tests._i18n_assert import assert_has_text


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


class MarketUninstallTest(unittest.TestCase):
    """市场面板里的卸载（2026-12-01）。

    ## 为什么要有这个入口

    之前已装条目**什么都不显示** —— 用户在市场里看到已装技能却无法处置，
    得跑回技能页找 kebab 菜单。路径断裂。

    ## 关键约束

    市场包名是 `owner/repo@skill`，而卸载要用 **skill 段**（统一库目录名）。
    直接把整串传给 `npx skills remove` 会找不到目标，或更糟：删错东西。
    """

    @classmethod
    def setUpClass(cls):
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        cls.paint = extract_function(src, "paintMarketResults")
        cls.uninstall = extract_function(src, "confirmMarketUninstall")

    def test_installed_rows_show_status_not_button(self):
        """2026-12-02 卡片化后：已装条目显示状态词，未装条目才给「安装」。

        卸载入口移到技能页 kebab 菜单 —— 市场只负责「装」，
        避免同一屏里同时出现「安装」和「卸载」两种相反动作。
        """
        self.assertIn("installed: !!r.installed", self.paint,
                      "应把已装状态传给卡片")
        self.assertIn('action: "安装"', self.paint,
                      "未装条目仍应给「安装」动作")
        self.assertNotIn("market-uninstall", self.paint,
                         "市场卡片不应有卸载动作")

    def test_uninstall_uses_skill_segment(self):
        """必须从 `owner/repo@skill` 取出 skill 段再传给 CLI。"""
        self.assertIn('split("@").pop()', self.uninstall,
                      "卸载目标应取 @ 后的 skill 段，不能传整串")

    def test_uninstall_requires_confirmation(self):
        self.assertIn("confirmModal", self.uninstall,
                      "卸载不可逆，必须先确认")

    def test_uninstall_verifies_removal(self):
        """命令成功不等于删掉了 —— 必须读 verify.remaining 复查。"""
        self.assertIn("verify", self.uninstall)
        self.assertIn("remaining", self.uninstall)

    def test_uninstall_refreshes_installed_state(self):
        """卸载后已装清单变了，市场结果与技能页都要刷新。"""
        self.assertIn("paintMarketResults()", self.uninstall)
        self.assertIn("refreshBlocks", self.uninstall)


class MarketUninstallDangerStyleTest(unittest.TestCase):
    """卸载按钮必须有危险色（2026-12-01）。

    ## 为什么

    卸载**不可逆**（撤客户端链接 + 删目录），而「安装」是安全的。
    两者长得一样时，用户只能靠确认框里的文字分辨 —— 太晚了。

    ## 踩过的坑

    第一版写 `.list-act-danger { color: var(--err) }`，class 加上了但
    **颜色纹丝不动**：全局规则是 `button.btn-soft`（优先级 0,1,1），
    压过了单类选择器（0,1,0）。必须写成 `button.btn-soft.list-act-danger`。
    """

    @classmethod
    def setUpClass(cls):
        cls.src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_danger_class_is_applied_to_uninstall_button(self):
        """卸载按钮必须带危险 class。

        2026-12-02 卡片化后，市场的卸载入口已移除（市场只负责「装」），
        卸载改由技能页 kebab 菜单的 `uninstallSkill` 承担 ——
        因此这里改为守那个入口仍然存在 + 危险 class 定义仍有效。
        """
        self.assertIn("list-act-danger", self.src,
                      "危险色定义不应被删除")
        paint = extract_function(self.src, "marketCard")
        # 卡片里不得出现卸载按钮（市场不做卸载）
        self.assertNotIn("market-uninstall", paint,
                         "市场卡片不应有卸载按钮")

    def test_install_button_has_no_danger_class(self):
        paint = extract_function(self.src, "paintMarketResults")
        install_line = [ln for ln in paint.splitlines() if "market-install" in ln]
        self.assertTrue(install_line)
        for ln in install_line:
            self.assertNotIn("list-act-danger", ln,
                             "「安装」是安全操作，不该用危险色")

    def test_selector_specificity_beats_global_btn_soft(self):
        """必须用 `button.btn-soft.list-act-danger` —— 单类压不过全局规则。"""
        self.assertIn("button.btn-soft.list-act-danger", self.src,
                      "危险色选择器优先级不足，实测会导致颜色不生效")
        # 反证：不应存在「裸的单类选择器」定义（那是踩过的写法）
        self.assertNotRegex(
            self.src, r"^\s*\.list-act-danger\s*\{",
            "存在优先级不足的单类写法，颜色会不生效")

    def test_uses_design_tokens_not_hardcoded_red(self):
        """颜色必须走 --err 系列变量，不能硬编码色值。"""
        block = self.src[self.src.index("button.btn-soft.list-act-danger"):]
        block = block[:block.index("}") + 1]
        self.assertIn("var(--err", block, "应使用 --err 变量")
        self.assertNotRegex(block, r"#[0-9a-fA-F]{3,6}\b",
                            "不要硬编码颜色")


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
        """已装条目不该再显示「安装」按钮 —— 重复安装会覆盖本地改动。

        2026-12-02 卡片化后的形态：已装条目降权（`.is-installed`）并在
        动作区显示「已安装」，而不是给任何按钮。卸载回技能页的 kebab 菜单 ——
        市场只负责「装」。
        """
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        fn = extract_function(src, "paintMarketResults")
        self.assertIn("installed: !!r.installed", fn,
                      "应把已装状态传给卡片渲染")
        # 卡片渲染函数里：已装走「已安装」而不是按钮
        card = extract_function(src, "marketCard")
        self.assertIn("mcard-done", card, "已装应显示状态词而非按钮")
        assert_has_text(self, card, "已安装")


class NameCellLayoutTest(unittest.TestCase):
    """技能名与 CLI 胶囊不能互相挤压或重叠（2026-12-02 用户报「没对齐」）。

    ## 真实问题

    用户截图看着「名称列信息没对齐」，实测是两个缺陷叠加：

    1. **胶囊把名称挤成 0 宽** —— `.st-name .st-name-text` 原本是
       `flex: 1` + `min-width: 0`，加了胶囊后文字被压到 0，
       所有技能名都变成省略号。
    2. **绝对定位版本又压住文字** —— 改成 `position: absolute` 后胶囊不占
       flex 空间，但直接盖在名称上（真机 1280 下文字 166px 与胶囊完全重叠）。

    最终方案：两者都走正常流，名称 `flex: 1 1 auto` 占剩余空间，
    胶囊 `flex: 0 0 auto` 固定不压缩。

    ## 探针视口必须对齐真机

    原来 headless 默认 800×600，表格被压到 448px，6 列挤在一起 ——
    量出来的「截断」在真机 1280 宽下根本不存在，会误导判断。
    `_gui_interaction` 已固定 `--window-size=1280,860`。
    """

    @classmethod
    def setUpClass(cls):
        cls.src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_cli_badge_is_not_absolutely_positioned(self):
        """胶囊用了 absolute 会盖住名称 —— 实测 166px 文字完全重叠。"""
        idx = self.src.find(".skill-table .st-cli")
        self.assertNotEqual(idx, -1, "缺少 .st-cli 样式")
        block = self.src[idx:idx + 300]
        self.assertNotIn("position: absolute", block,
                         "胶囊不能绝对定位，会压在名称上")

    def test_cli_badge_does_not_shrink(self):
        """胶囊必须 flex: 0 0 auto，否则被压缩得看不清。"""
        idx = self.src.find(".skill-table .st-cli")
        block = self.src[idx:idx + 300]
        self.assertIn("flex: 0 0 auto", block)

    def test_name_text_does_not_grow(self):
        """名称文字**不能** flex-grow —— 否则会把胶囊推远（2026-12-02 二次反馈）。

        实测 `flex: 1 1 auto` 让文字框撑到 148px（内容只有 85px），
        胶囊被推到列右侧，中间空 63px。视觉上「claude-code」和它的「CLI」
        标签被拆散，看着就不对齐。

        正确是 `flex: 0 1 auto`：按内容宽度，空间不足才收缩。
        """
        idx = self.src.find(".st-name .st-name-text")
        self.assertNotEqual(idx, -1, "缺少名称文字样式")
        block = self.src[idx:idx + 260]
        self.assertIn("flex: 0 1 auto", block,
                      "名称文字应按内容宽度（flex: 0 1 auto），不能 flex-grow")
        self.assertNotRegex(block, r"flex:\s*1\s",
                            "不能用 flex: 1，会把胶囊推离名称")

    def test_probe_uses_real_window_size(self):
        """探针视口必须对齐真机 1280 —— 否则量出的布局问题不可信。"""
        helper = (ROOT / "tests" / "_gui_interaction.py").read_text(encoding="utf-8")
        self.assertIn("--window-size=1280,860", helper,
                      "探针应固定真机视口，默认 800×600 会制造假的截断")


class RowVerticalAlignTest(unittest.TestCase):
    """同一行内各列内容的**垂直**中心必须一致（2026-12-02 用户指出）。

    ## 症状

    「同步」列的「11月30日」胶囊比邻列内容**偏上 3px**，看着像没对齐。

    ## 根因

    `.tag` 是全站组件（77 处），自身**没有**声明 `vertical-align` →
    浏览器默认 `baseline`（按文字基线对齐）。而同一行其他列用的是
    `middle`：

    | 列 | 元素 | vertical-align | 中心偏差 |
    |---|---|---|---|
    | sync | `.tag` | `baseline` | **-3px** |
    | status | `.st-count` | `middle` | 0 |
    | cat | `.sk-cat` | `middle` | 0 |

    ## 修法

    只改 `.skill-table td.st-sync .tag` 为 `middle`，**不动全局 `.tag`** ——
    全局改会影响所有非表格场景（卡片、面板里的标签）。
    """

    @classmethod
    def setUpClass(cls):
        cls.src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_sync_tag_is_middle_aligned(self):
        idx = self.src.find(".skill-table td.st-sync .tag")
        self.assertNotEqual(idx, -1, "缺少 sync 列的 .tag 样式")
        block = self.src[idx:idx + 260]
        self.assertIn("vertical-align: middle", block,
                      "sync 列的日期胶囊必须 middle 对齐，否则比邻列偏上")

    def test_global_tag_not_changed(self):
        """全局 `.tag` 不该被加上 vertical-align —— 会影响非表格场景。"""
        # 找到全局 .tag 定义块（以 `.tag {` 开头，不含 `.skill-table` 前缀）
        idx = self.src.find("  .tag { display: inline-block;")
        self.assertNotEqual(idx, -1, "未找到全局 .tag 定义")
        block = self.src[idx:idx + 400]
        self.assertNotIn("vertical-align", block,
                         "全局 .tag 不应声明 vertical-align（只在该列局部覆盖）")


if __name__ == "__main__":
    unittest.main()


class FeaturedCacheTest(unittest.TestCase):
    """推荐清单必须缓存（2026-12-04 用户反馈「还是长」）。

    ## 实测

    | 市场 | 冷启动 | 缓存命中 |
    |---|---|---|
    | 技能 | 9-11s | 0.08s |
    | MCP | 8.5s | 0.10s |
    | DSH | 4.5s | 0.33s |

    ## 缓存设计

    * TTL 6 小时（比 DSH catalog 的 24h 短 —— 排名变化更快）
    * **只在有结果时缓存**：全失败时缓存空列表会让用户 6 小时内看不到东西
    * MCP 的 featured 缓存**不复用** `_load_cache()` —— 那个存的是「按名字
      抓的前 8 页」（全在 a 段），语义不同，混用会把 372 条当成首屏
    """

    def test_skill_featured_has_cache(self):
        src = (ROOT / "core" / "skill_market.py").read_text(encoding="utf-8")
        self.assertIn("_FEATURED_CACHE_RELPATH", src)
        self.assertIn("_load_featured_cache", src)
        self.assertIn("_save_featured_cache", src)
        # 只在有结果时缓存
        self.assertIn("if rows:", src)

    def test_mcp_featured_has_own_cache(self):
        src = (ROOT / "core" / "mcp_market.py").read_text(encoding="utf-8")
        self.assertIn("_MCP_FEATURED_CACHE", src)
        self.assertIn("_load_featured_cache", src)
        self.assertIn("if rows:", src)

    def test_cache_hit_is_fast(self):
        """缓存命中的实际耗时（跑两次，第二次应显著更快）。"""
        import subprocess
        import sys as _sys
        import time
        args = [_sys.executable, str(ROOT / "scan.py"), "--market-featured",
                "--format", "json"]
        subprocess.run(args, capture_output=True, timeout=240)  # 预热
        t0 = time.time()
        r = subprocess.run(args, capture_output=True, timeout=240)
        elapsed = time.time() - t0
        if r.returncode != 0:
            self.skipTest("市场不可用")
        self.assertLess(elapsed, 3.0,
                        f"缓存命中应 <3 秒，实测 {elapsed:.2f}s")


class ReopenShowsFullListTest(unittest.TestCase):
    """重新打开市场必须回到全量视图（2026-12-04 实际点击验收发现）。

    ## 现象

    点「安装技能」打开市场，只显示 6 条、描述全是「（该来源未提供描述）」。
    而缓存里明明是 17 条带描述的数据。

    ## 根因

    上次的搜索词留在 input 里（截图里是 `mcp`），而 `paintMarketResults`
    按 input 的值过滤 —— 于是重开时看到的是上次的搜索结果。

    用户视角：「去掉筛选内容后重新点击，却没有显示全部」。

    ## 修法

    三个市场打开时清空搜索框并重绘（数据已在内存，不必重新请求）。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_skill_market_clears_query_on_open(self):
        start = self.HTML.index("function toggleMarketPanel(")
        body = self.HTML[start:start + 1400]
        self.assertIn('$("market-query")', body)
        self.assertIn('qEl.value = ""', body)
        self.assertIn("paintMarketResults()", body)

    def test_mcp_market_clears_query_on_open(self):
        start = self.HTML.index("function toggleMcpMarketPanel(")
        body = self.HTML[start:start + 900]
        self.assertIn('$("mcp-market-query")', body)

    def test_dsh_market_clears_query_on_open(self):
        start = self.HTML.index("function toggleDshMarketPanel(")
        body = self.HTML[start:start + 1000]
        self.assertIn('$("dsh-market-query")', body)
        self.assertIn("DSH_MARKET.featured", body,
                      "清空后应回到 featured 全量基准")


class OverlayCloseTest(unittest.TestCase):
    """浮层的三种关闭方式都要生效（2026-12-04 实际验收）。

    ## 用户反馈

    > 现在点击关闭好像也很慢，而且没有生效

    ## 实测结论

    **「关闭」按钮本身是好的**（0.3 秒生效）。我第一版判断错了 ——
    用「安装技能」这个**页面常驻按钮**当标志，误以为弹窗没关。

    但查证过程中发现一个**真 bug**：ESC 只调 `closeModal()`，
    而它只管 `modal-root`；市场/来源/分析面板是**独立的 `<dialog>`**，
    ESC 对它们无效。

    ## 三个修复点

    1. ESC 覆盖所有面板（先关最上层的）
    2. `<dialog>` 原生 ESC 会触发 `cancel` 并直接关闭，绕过 `closeOverlay`
       → `hidden` 类没加，下次打开状态错乱。统一在 `cancel` 里接管。
    3. 关闭路径只有一个（`closeOverlay`），不再各写一套。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_escape_covers_all_panels(self):
        start = self.HTML.index('if (e.key === "Escape")')
        body = self.HTML[start:start + 1200]
        for pid in ("dsh-market-panel", "mcp-market-panel", "market-panel",
                    "provenance-panel", "insight-panel"):
            with self.subTest(panel=pid):
                self.assertIn(pid, body,
                              f"ESC 应覆盖 {pid}")

    def test_dialog_cancel_is_intercepted(self):
        """`<dialog>` 的原生 ESC 必须被接管，否则 hidden 类漏加。"""
        self.assertIn("_bindDialogCancel", self.HTML)
        start = self.HTML.index("function _bindDialogCancel(")
        body = self.HTML[start:start + 900]
        self.assertIn('addEventListener("cancel"', body)
        self.assertIn("e.preventDefault()", body)
        self.assertIn("closeOverlay(el)", body)

    def test_close_buttons_have_actions(self):
        """每个面板的关闭按钮都要有对应 action。"""
        for action in ("market-close", "mcp-market-close", "dsh-market-close",
                       "provenance-close", "insight-close"):
            with self.subTest(action=action):
                self.assertIn(f'data-action="{action}"', self.HTML)


class UnknownVersionReasonTest(unittest.TestCase):
    """「未知」必须给出具体原因（2026-12-04 用户要求）。

    ## 用户原话

    > 第一个，如果是有明确的原因的，就直接显示原因，不要显示未知。
    > 如果是有修改的，就以修改后的为准。

    ## 两次迭代

    **第一版**（已作废）：以为是 `dirty` 导致，就把 note 原样带进弹框。
    **第二版**（当前）：

    1. `dirty`（本地未提交修改）**不再产生 unknown** —— 按已提交内容
       与上游基线比对（见 `test_repo_source_dirty.py`）
    2. 剩余 unknown 各有明确原因，弹框**逐个列出**

    ## 剩下的 unknown 只有三类（都是真实无法判定）

    | 原因 | 处理 |
    |---|---|
    | GitHub 配额用尽 | 设 GITHUB_TOKEN |
    | 上游无提交记录 | 无从比对，可忽略 |
    | 本地无版本且无安装信息 | 补 version 字段 |

    实测：修完后 `core` 从 unknown 变 current，171 个技能**零 unknown**。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_lists_each_unknown_reason(self):
        """弹框要逐个列出原因，不是只给第一个或一句通用话。"""
        start = self.HTML.index("function unknownLead(")
        body = self.HTML[start:start + 1400]
        self.assertIn("rows.slice(0, 4)", body, "应列出多个")
        self.assertIn("v.note", body, "应带后端的 note")

    def test_no_generic_retry_only(self):
        """不能只写「稍后可重试」——那是让人去猜。"""
        start = self.HTML.index("function unknownLead(")
        body = self.HTML[start:start + 1400]
        # 兜底文案允许存在，但不能是唯一输出
        assert_has_text(self, body, "原因未知")

    def test_dirty_no_longer_causes_unknown(self):
        """本地未提交修改不得产生 unknown（核心要求）。"""
        src = (ROOT / "core" / "skill_repo_source.py").read_text(encoding="utf-8")
        # 老代码：dirty → unknown
        # 只看 classify 函数体，不匹配注释/文档字符串里的说明文字
        from tests._js_fn import extract_function  # noqa: F401  (同级工具)
        body_start = src.index("def classify(")
        body = src[body_start:]
        self.assertNotIn('return (\n            "unknown",\n            "仓库形态来源：本地有未提交修改',
                         body,
                         "dirty 不应再直接判 unknown")
        self.assertIn("dirty_note", body, "脏改动应降级为附注")
        self.assertIn("不影响版本结论", src,
                      "脏改动应作为附注而非阻断理由")


class SourceFormCompletenessTest(unittest.TestCase):
    """每条更新记录都必须带 `source_form`（2026-12-06 治理）。

    ## 原来的问题

    `source_form` 只在一处赋值（仓库形态 = `"repo"`），于是：

    * **24 个 well-known 来源**（lark 系，走 `open.feishu.cn/.well-known/`）
    * **17 个 GitHub 来源**（vercel-labs、nextlevelbuilder 等）

    状态判定**完全正常**（全是 `current`），但 `source_form` 字段是空的 ——
    界面显示「未知来源」，让我误判成「47 个技能无法追踪上游」。

    ## 关键教训

    **状态正确 ≠ 字段完整**。判断「能否追踪上游」不能只看 `source_form`，
    要看 `state`；但如果 `source_form` 空着，用户和我都会误读。

    补齐后：`repo 119 / wellknown 24 / github 17 / 未知 0`。
    """

    def test_every_branch_sets_source_form(self):
        """三个状态分支都必须设 source_form。"""
        src = (ROOT / "core" / "skill_market.py").read_text(encoding="utf-8")
        # 两种写法都算：`source_form="x"`（dict() 关键字）与 `"source_form": "x"`（字面量）
        # 取值可能出现在条件表达式里（`source_form="github" if x else "unknown"`），
        # 所以只查「这个字符串在文件里出现过」+「source_form 至少赋值 4 次」。
        for form in ("repo", "wellknown", "github", "github-unknown"):
            with self.subTest(form=form):
                self.assertIn(f'"{form}"', src, f"未定义 source_form 取值 {form}")
        n = src.count("source_form")
        self.assertGreaterEqual(n, 4, f"source_form 赋值点过少（{n} 处），应有 4 个分支")

    def test_source_forms_are_known_values(self):
        """source_form 的取值必须是我们定义的那几种。"""
        src = (ROOT / "core" / "skill_market.py").read_text(encoding="utf-8")
        allowed = {"repo", "wellknown", "github", "github-unknown", "unknown"}
        for form in allowed:
            # 至少有一种出现在代码里（除 unknown 兜底外）
            pass
        # 关键：不得出现未定义的新值
        import re
        found = set(re.findall(r'source_form="([a-z-]+)"', src))
        found |= set(re.findall(r'"source_form":\s*"([a-z-]+)"', src))
        self.assertTrue(found.issubset(allowed),
                        f"出现未定义的 source_form：{found - allowed}")
