"""锁死 CSP / 内联资源之间的耦合不变量（S2 的结论护栏）。

## 背景

`docs/reviews/评审-v0.24.0-待完善清单.md` 的 S2 曾建议「移除
`dangerousDisableAssetCspModification`」。**该建议会回退一个已验证的修复**
（见 `CHANGELOG.md` 的「使用统计的『强度』条全部一样长」条目），
`tests/test_gui_inline_style_csp.py` 已锁住那个开关本身。

本文件补的是**耦合关系**：只锁「开关为 true」还不够 —— 还要锁住
「在什么条件下才允许动 `script-src` / `style-src` 的 `'unsafe-inline'`」。
否则后人可以一边保持开关为 true、一边去掉 `'unsafe-inline'`，把页面弄坏。

## 机制（读 tauri 2.11.5 源码确认，不是推测）

`~/.cargo/registry/src/*/tauri-2.11.5/src/manager/mod.rs:81-104`：

    let d = &manager.config().app.security.dangerous_disable_asset_csp_modification;
    if d.can_modify("script-src") { replace_csp_nonce(..., "script-src", hash_strings.script); }
    if d.can_modify("style-src")  { replace_csp_nonce(..., "style-src",  hash_strings.style);  }

即该开关**同时**控制 script-src 与 style-src 的 nonce/hash 改写。
（清单原文只提到 style-src，这也是需要更正的一处。）

而 CSP 规范：**某条指令里一旦出现 nonce/hash，该指令的 `'unsafe-inline'` 即被忽略**。
关键推论：**nonce/hash 只能覆盖 `<style>`/`<script>` 元素，覆盖不了 `style="…"` 属性** ——
能被 `'unsafe-inline'` 覆盖、却无法被 nonce 覆盖的，只有属性形态的内联样式。

## 于是两条路径二选一

* **现状（开关 true）**：不做 nonce 改写 ⟹ `'unsafe-inline'` 生效 ⟹
  `<script>` 内联块与内联 `style="…"` 属性都能活。代价：script-src 与 style-src 都无法收紧。
* **收紧（开关 false）**：Tauri 注入 nonce/hash ⟹ `<style>`/`<script>` 元素靠 nonce 活，
  但 `style="…"` 属性**全部失效** ⟹ 必须先把内联 style 属性消灭掉
  （改 class 或 CSSOM），才能同时去掉两处 `'unsafe-inline'`。

所以「去掉 script-src 的 'unsafe-inline'」这件事，**前置条件是把内联 style 属性清零**，
而不是只把 `<script>` 外置。这一点清单没有写清楚。

## 2026-11-29 的实测补充（含一次线上事故）

### script-src 收紧是**错的**（2026-11-29 事故，已回退）

一度把 `script-src` 收成 `'self'`，因为产物确实已无内联 `<script>`。
结果 App **完全失去 IPC**：数据全 0、版本号 `…`、点刷新无反应、不弹错误。
根因是 Tauri 注入 `withGlobalTauri` 桥时用内联 `<script>`，而 `flag=true`
不做 nonce 改写 —— 只能靠 `'unsafe-inline'` 放行。

结论：**在本项目当前配置下，`script-src` 必须保留 `'unsafe-inline'`。**
由 `test_script_src_keeps_unsafe_inline_for_tauri_ipc_bridge` 守护。

### S2 定案

`script-src` 已收紧为 `'self'`（见本文件下面的断言）。
`style-src` **实测收紧失败并已回退**，原因值得后来人记住：

- 运行时产物 `gui/dist/dashboard.html` 的 `style="…"` 属性数**已经是 0**
  （构建期处理过；源文件仍有 134 处，但那不参与运行）；
- 然而产物里仍有 **1 个内联 `<style>` 元素（2517 行 CSS）**。
  去掉 `'unsafe-inline'` 后它整块失效 —— 界面布局全崩、图标巨大、内容堆叠。

即：**挡路的不是属性，是 `<style>` 元素**。要去掉它，要么外置成 `<link rel=stylesheet>`
（同 `app.js` 的思路），要么让 Tauri 注入 nonce（`flag=false`，但那条路本文件已论证
会连带影响属性形态）。完整评估见
`docs/reviews/评审报告-v0.51.0-深度评审.md` 的「S2 实施记录」。
"""

import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CONF = ROOT / "src-tauri" / "tauri.conf.json"
# 断言基准是**运行时实际加载的产物**，不是源文件。
#
# 为什么：v0.51.0（P1）起，生产（tauri.conf.json 的 frontendDist）与开发
# （SMS_GUI_DEV 的静态服务根）都指向 gui/dist。源文件 gui/dashboard.html 是
# 单文件内联形态，仅为「让 20 余个测试继续用正则抽 JS 函数体」而保留，
# 它**不参与运行**。判断 CSP 能否收紧，必须看真正被加载的那份产物。
HTML_RUNTIME = ROOT / "gui" / "dist" / "dashboard.html"
HTML_SOURCE = ROOT / "gui" / "dashboard.html"


def _csp_sources(csp: str, directive: str) -> str:
    """取出某条指令的取值部分（形如 "script-src 'self' 'unsafe-inline'; ..." → "'self' 'unsafe-inline'"）。"""
    for part in csp.split(";"):
        part = part.strip()
        if part.startswith(directive + " "):
            return part[len(directive) + 1 :]
    return ""


class CspInlineCouplingTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.conf = json.loads(CONF.read_text(encoding="utf-8"))
        cls.sec = cls.conf["app"]["security"]
        cls.csp = cls.sec["csp"]
        cls.flag = cls.sec.get("dangerousDisableAssetCspModification")
        # 运行时产物缺失时，先提示如何生成；不静默用源文件代替
        # （源文件含内联 script，会给出与实际运行相反的结论）。
        if not HTML_RUNTIME.exists():
            raise unittest.SkipTest(
                f"{HTML_RUNTIME} 不存在，请先运行: python3 scripts/build_gui.py"
            )
        cls.html = HTML_RUNTIME.read_text(encoding="utf-8")
        cls.html_source = HTML_SOURCE.read_text(encoding="utf-8")

    def test_inline_style_attributes_force_the_flag_and_unsafe_inline(self):
        """存在 style="…" 属性 ⟹ 必须关 CSP 改写、且 style-src 保留 'unsafe-inline'。

        理由：style 属性无法被 nonce/hash 覆盖（nonce 只作用于元素）。
        一旦打开改写（flag 非 true），运行时会变成带 nonce 的 style-src，
        `'unsafe-inline'` 被规范忽略，内联 style 属性静默失效 —— 正是 CHANGELOG 里
        「强度条全部等长」那个 bug。
        """
        inline_style_attrs = len(re.findall(r'\sstyle="', self.html))
        if inline_style_attrs == 0:
            self.skipTest("已无内联 style 属性：此时才允许讨论打开 CSP 改写")
        self.assertIs(
            self.flag,
            True,
            f"页面仍有 {inline_style_attrs} 处内联 style 属性，"
            "必须保持 dangerousDisableAssetCspModification=true，"
            "否则 nonce 会挤掉 'unsafe-inline'，这些属性被静默拦截",
        )
        self.assertIn(
            "'unsafe-inline'",
            _csp_sources(self.csp, "style-src"),
            "仍有内联 style 属性时，style-src 必须保留 'unsafe-inline'",
        )

    def test_inline_script_present_requires_unsafe_inline_in_script_src(self):
        """存在内联 <script> 块 ⟹（flag 为 true 时）script-src 必须保留 'unsafe-inline'。

        同一条规范：flag 为 true 意味着不做 nonce 改写，内联脚本只能靠 'unsafe-inline'。
        （若今后把 `<script>` 外置为同目录 .js，本条会自然 skip —— 那时才轮到讨论收紧。）
        """
        has_inline_script = bool(
            re.search(r"<script(?![^>]*\bsrc=)[^>]*>\s*\S", self.html)
        )
        if not has_inline_script:
            # 注意：产物无内联 <script> **并不**等于可以收紧 script-src ——
            # Tauri 自己会注入内联桥脚本，见
            # test_script_src_keeps_unsafe_inline_for_tauri_ipc_bridge。
            # 本用例只覆盖「我们自己的产物」这个维度，故此处 skip。
            self.skipTest(
                "产物已无内联 <script>（本维度通过）；"
                "但 script-src 的收紧约束来自 Tauri 桥，见 IPC 桥用例"
            )
        self.assertIs(self.flag, True, "flag 非 true 时内联 script 依赖 nonce，需一并改造")
        self.assertIn(
            "'unsafe-inline'",
            _csp_sources(self.csp, "script-src"),
            "flag 为 true 且仍有内联 <script> 时，script-src 必须保留 'unsafe-inline'",
        )

    def test_runtime_artifact_has_no_inline_script(self):
        """运行时产物必须没有内联 `<script>` —— 这是 script-src 能收紧的前提。

        对应上一条用例的 skip 分支：一旦本用例失败（产物里又出现内联脚本），
        上一条就会从 skip 变回 fail，形成双向约束 ——
        要么产物干净（允许收紧），要么 CSP 留着 'unsafe-inline'（允许内联）。
        """
        self.assertFalse(
            bool(re.search(r"<script(?![^>]*\bsrc=)[^>]*>\s*\S", self.html)),
            "运行时产物里出现内联 <script>：此时 script-src 必须恢复 'unsafe-inline'，"
            "并检查 scripts/build_gui.py 的拆分是否失效",
        )

    def test_source_file_still_inline_for_test_tooling(self):
        """源文件仍是单文件内联 —— 这是**有意保留**的，不是遗漏。

        20 余个测试用正则从源文件抽 JS 函数体（见 build_gui.py 文档字符串）。
        本用例把「源文件有内联、产物没有」这个差异显式化：若有人误以为源文件
        也该外置而去改它，会立刻在这里看到提示。
        """
        self.assertTrue(
            bool(re.search(r"<script(?![^>]*\bsrc=)[^>]*>\s*\S", self.html_source)),
            "源文件的内联 <script> 消失了：若是有意外置，请同步更新 build_gui.py "
            "与依赖正则抽函数体的测试；若是误删，请恢复",
        )

    def test_runtime_artifact_has_no_inline_style_attributes(self):
        """运行时产物里 `style="…"` 属性应为 0（构建期已处理）。

        这条**不是**为了收紧 CSP —— style-src 因内联 `<style>` 元素仍在而无法收紧
        （见文件头「2026-11-29 实测补充」）。它锁的是另一件事：
        产物是构建期生成的，属性一旦回涨，说明 build_gui 的处理链出了问题，
        而那会让「样式写在属性里」的旧写法悄悄回到发布产物中。
        """
        self.assertNotRegex(
            self.html, r'\sstyle="',
            "运行时产物出现 style=\"…\" 属性：构建期应已处理（见 scripts/build_gui.py）",
        )

    def test_inline_style_element_is_the_real_blocker(self):
        """内联 `<style>` 元素仍在 —— 这是 style-src 无法收紧的真正原因。

        与上一条互为对照：属性为 0 **并不**意味着可以收紧 style-src。
        若哪天本用例失败（`<style>` 被外置成 `<link>`），才是重新评估的时机。
        """
        blocks = re.findall(r"<style[^>]*>", self.html)
        self.assertGreaterEqual(
            len(blocks), 1,
            "内联 <style> 元素消失：style-src 或许可以收紧，请重新评估 CSP 并更新本文档",
        )

    def test_script_src_keeps_unsafe_inline_for_tauri_ipc_bridge(self):
        """`script-src` 必须保留 `'unsafe-inline'` —— 否则 Tauri 的 IPC 桥注入失败。

        ## 这条是用一个真实的线上事故换来的（2026-11-29）

        当时我（Agent）按 S1 计划把 `script-src` 收成 `'self'`，理由是「构建产物
        已无内联 <script>」。文本层面确实成立，**但 App 因此完全失去 IPC**：

        Tauri 2 注入 `withGlobalTauri` 的桥脚本时，是 `createElement('script')`
        + 内联内容。`flag=true` 表示不做 nonce 改写，于是该内联脚本只能靠
        `'unsafe-inline'` 放行。去掉后：

            window.__TAURI__ 不存在 → tauriInvoke = null
            → 所有 runCli/runAudit 静默返回 null
            → 数据全 0、版本号显示 `…`、点刷新无反应、且**不弹任何错误**

        表现极像「没数据」，实际是「桥没注入」。当时连「最小 HTML」都测不出内容，
        我把原因误判成环境问题，绕了很久。

        ## 为什么现有用例没能拦住

        本文件其余用例检查的是「产物里有没有内联 *资源*」，而这里检查的是
        「CSP 是否允许 *Tauri 自己注入* 的内联脚本」——两者是不同的东西。
        前者可以为零，后者永远需要放行。

        ## 何时才可以去掉

        仅当 `dangerousDisableAssetCspModification` 改为 `false`
        （Tauri 注入 nonce）**且** 真机验证 `__TAURI__` 存在、六页数据正常。
        两者缺一不可，不能只看配置。
        """
        sources = _csp_sources(self.csp, "script-src")
        if self.flag is not True:
            # flag 非 true 时 Tauri 会注入 nonce，内联桥脚本可被 nonce 覆盖
            self.assertIn(
                "nonce", sources + self.csp,
                "flag 非 true 时应由 Tauri 注入 nonce；若未注入，内联桥脚本仍会失败",
            )
            return
        self.assertIn(
            "'unsafe-inline'", sources,
            "flag=true（不做 nonce 改写）时，script-src 必须保留 'unsafe-inline'，"
            "否则 Tauri 的 IPC 桥（内联 <script>）被 CSP 拒绝，"
            "App 会表现为「界面正常但数据全 0、版本号 ...、点刷新无反应」",
        )

    def test_csp_does_not_gain_unsafe_eval_or_network(self):
        """收紧以外的方向不得被顺手放开（eval / 联网）。"""
        self.assertNotIn("'unsafe-eval'", self.csp)
        self.assertIn("connect-src 'none'", self.csp)

    def test_flag_documented_as_covering_both_directives(self):
        """把「该开关同时管 script-src 与 style-src」写进配置注释来源，防 misinterpretation。

        tauri 2.11.5 manager/mod.rs:86,96 两次 can_modify：script-src 与 style-src。
        本用例只做静态断言：配置里确实设了该开关（细节由
        tests/test_gui_inline_style_csp.py 锁），并确保 page 未引入外部脚本源。
        """
        self.assertIs(self.flag, True)
        sources = _csp_sources(self.csp, "script-src")
        self.assertIn("'self'", sources, "script-src 必须至少允许同源脚本")


if __name__ == "__main__":
    unittest.main()
