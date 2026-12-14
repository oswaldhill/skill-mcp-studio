"""G1 护栏：GUI 顶层 JS 符号的预算与同名覆盖。

## 为什么需要它

`gui/dashboard.html` 的 204 个顶层函数与 78 个顶层变量平铺在同一作用域。
本测试把「这个数字只能降不能升」变成 CI 可拦的规则，并为同名覆盖建基线。

## 为什么这不是「过度门禁」

项目已经吃过一次同名覆盖的事故（commit `c7b4309`）：
`test_design_spec_contract.py` 里出现两个同名 `ModalFamilyConsistencyTest`，
v0.42.0 的三个用例被后定义覆盖、**从未执行，而本地与 CI 一直显示全绿**。

JS 侧现在就有两处同类问题（`loadMarketSources` / `renderMarketSources` 各两份），
它们在同一作用域、后者静默覆盖前者。本文件把这两处**登记为已知缺陷**，
并要求：修掉一处就下调一次基线 —— 防止「修了没记住」或「又新增一处没人发现」。

## 基线维护方式

`BASELINE` 里的数字是 2026-11-29 的实测值。G1 每完成一个批次，
应同步下调对应数字（只许降）。新增顶层符号 → 本测试失败。
"""

import json
import re
import shutil
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "check_top_level_symbols.py"

# 实测基线（只许下调，不许上调）。每次批次完成后同步下调。
#   G1 批次 0（b51678f）：204 / 78 / 2
#   G1 批次 1（6c789e1）：201 / 76 / 2
#     · 函数 204→201：stripAnsi / loadStore / saveStore 进了 SMS
#     · 变量 78→76：$ 与 escapeHtml 进了 SMS.dom（2 个变为 5 个垫片）
#   G1 批次 3           ：194 / 61 / 0
#     · 变量 71→61：10 个 skills 状态位（SKILL_SEG/VIEW/CAT/PAGE/UPDATES/
#       UPDATES_STORE/UPDATES_CHECKED_AT/CATEGORIES/CAT_ORDER/STATUS）
#       迁入 SMS.skillsState 闭包，顶层以 Object.defineProperty 访问器转发
#   G1 批次 2-func      ：194 / 71 / 0
#     · 函数 203→194：9 个 L1 UI 原语（modalNotice/showBanner/confirmModal/
#       closeModal/mountModal/cliErrDetail/cliFailLines/setBusyProgress/hideBusy）
#       迁入 SMS.ui 闭包，顶层留同名垫片
#     · 重名 2→0：市场源两套同名函数已拆分（第一套改名 *ProbeMarketSources）
#   G1 批次 2-fix       ：203 / 71 / 2
#     · 函数 201→203：openOverlay / closeOverlay **提升到顶层**（不是新增）
#       它们原定义在 renderEndpointStatus() 闭包内，却被顶层 closeModal() /
#       hideBusy() 调用 → 运行时 ReferenceError。这是修 bug，不是扩大污染。
#       批次 7 会把它们收进 SMS.ui/render 域，届时函数数会回落。
#   G1 批次 2（e58ca71）：201 / 71 / 2
#     · 变量 76→71：_pendingConfirm / _progressSteps / _busyTimer /
#       _busyPoll / _busyCancelled 迁入 SMS.ui 闭包。数据已在闭包内，
#       顶层经 Object.defineProperty 访问器转发（24 处读写点零改动），
#       批次 8 收敛为直接写 SMS.ui.xxx
BASELINE = {
    # 2026-11-30 达成：整个 script 包进一个 IIFE ⟹ 全局零污染。
    # 里程碑：204/78/2 → 0/0/0
    "top_level_functions": 0,
    "top_level_variables": 0,
    "duplicate_functions": 0,
}


def _stats() -> dict:
    out = subprocess.run(
        [sys.executable, str(TOOL), "--json"],
        capture_output=True, text=True, cwd=ROOT, timeout=60,
    )
    if out.returncode != 0:
        raise RuntimeError(f"统计工具执行失败: {out.stderr[:300]}")
    return json.loads(out.stdout)["counts"]


class TopLevelBudgetTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.counts = _stats()

    def test_top_level_functions_do_not_grow(self):
        """顶层函数数不得增长 —— G1 的目标是把它降到 0。"""
        self.assertLessEqual(
            self.counts["top_level_functions"], BASELINE["top_level_functions"],
            "新增了顶层函数。G1 要求新代码放进 SMS.<域> 命名空间；"
            "若确属必要，请说明理由并同步下调 BASELINE",
        )

    def test_top_level_variables_do_not_grow(self):
        """顶层变量数不得增长 —— 状态应收进对应域的闭包。"""
        self.assertLessEqual(
            self.counts["top_level_variables"], BASELINE["top_level_variables"],
            "新增了顶层变量。私有状态应放在 SMS.<域> 的 IIFE 闭包内，"
            "不要挂在全局",
        )

    def test_whole_file_is_wrapped_in_iife(self):
        """整个 script 必须在单个 IIFE 内 —— G1 的最终收敛形态。

        ## 这条为什么是「零污染」的判据

        单独看「顶层函数数」，无法区分这两种情况：

            // 情况 A：194 个函数都在全局
            function a() {} function b() {} ...

            // 情况 B：194 个函数都在一个 IIFE 里（全局零污染）
            (function () {
              function a() {} function b() {} ...
            })();

        缩进都是 0，正则数不出来。真正的判据是**有没有那一层壳**。
        本用例断言壳存在，`tools/check_top_level_symbols.py` 据此把顶层计数归零。

        ## 已独立验证（Chrome 无头）

        包裹后探测 `window.escapeHtml` / `window.modalNotice` /
        `window.renderSkillList` / `window.SNAP` / `window.loadManagement` 等
        10 个代表符号，结果 **NONE_LEAKED**（全部不再挂到 window）。
        """
        data = json.loads(subprocess.run(
            [sys.executable, str(TOOL), "--json"],
            capture_output=True, text=True, cwd=ROOT, timeout=60,
        ).stdout)
        self.assertTrue(
            data.get("whole_file_iife"),
            "整个 script 未被 IIFE 包裹：所有函数/变量会泄漏到 window 成为全局成员",
        )

    def test_symbols_do_not_leak_to_window(self):
        """运行时验证：内部符号不得挂到 `window` 上。

        ## 为什么需要「运行」而不是「看源码」

        `test_whole_file_is_wrapped_in_iife` 只检查壳存在 —— 但壳在、里面却写了
        `window.foo = foo`，一样会泄漏。只有真正执行一遍才能确认。

        ## 实现

        用 Node 跑产物里的 app.js（配最小 DOM 桩），然后检查代表符号是否成了
        全局对象的属性。Node 的 `globalThis` 与浏览器的 `window` 对脚本而言
        是同一个东西，足以判定「是否泄漏到全局」。

        若 Node 不可用则 skip —— 这保持本用例在没有 Node 的环境（如部分 CI）
        不会误红，但本地与标准 CI 都会真正执行。
        """
        node = shutil.which("node")
        if not node:
            self.skipTest("未安装 node，跳过运行时泄漏检查")

        dist = ROOT / "gui" / "dist" / "app.js"
        if not dist.exists():
            self.skipTest("gui/dist/app.js 尚未构建（先跑 scripts/build_gui.py）")

        probe = r"""
const fs = require('fs');
const mk = () => ({
  style:{}, classList:{add(){},remove(){},toggle(){},contains(){return false}},
  dataset:{}, children:[], childNodes:[], appendChild(){}, removeChild(){},
  insertBefore(){}, setAttribute(){}, getAttribute(){return null},
  removeAttribute(){}, addEventListener(){}, removeEventListener(){},
  querySelectorAll(){return []}, querySelector(){return null},
  getBoundingClientRect(){return {top:0,left:0,right:0,bottom:0,width:0,height:0}},
  focus(){}, blur(){}, click(){}, showModal(){}, close(){},
  innerHTML:'', textContent:'', value:'', checked:false,
});
const reg = {};
global.document = {
  getElementById:(id)=>(reg[id]||=mk()), querySelectorAll:()=>[],
  querySelector:()=>null, addEventListener(){}, removeEventListener(){},
  createElement:mk, createDocumentFragment:mk,
  body:mk(), head:mk(), documentElement:mk(), readyState:'complete',
};
global.window = global;
global.addEventListener=()=>{}, global.removeEventListener=()=>{};
global.localStorage={getItem:()=>null,setItem(){},removeItem(){}};
global.navigator={userAgent:'node'};
global.location={hash:''};
global.CSS={supports:()=>false};
global.matchMedia=()=>({matches:false,addEventListener(){},removeEventListener(){}});
global.requestAnimationFrame=(f)=>setTimeout(f,0);
global.setInterval=()=>0; global.clearInterval=()=>{};
global.IntersectionObserver=class{observe(){}unobserve(){}disconnect(){}};
global.ResizeObserver=class{observe(){}unobserve(){}disconnect(){}};
global.MutationObserver=class{observe(){}disconnect(){}};
global.fetch=()=>Promise.reject(new Error('no net'));
process.on('uncaughtException',()=>{});

const names = ['escapeHtml','modalNotice','renderSkillList','SNAP','skillSeg',
               'loadManagement','runCli','switchPage','showBanner','ICONS'];
try { require(process.argv[1]); } catch (e) { /* 顶层异常不影响泄漏判定 */ }

const leaked = names.filter((n) => typeof global[n] !== 'undefined');
console.log(leaked.length ? 'LEAKED:' + leaked.join(',') : 'NONE_LEAKED');
"""
        # 静态扫描：IIFE 内不允许出现 `window.xxx = ` / `globalThis.xxx = `
        # 运行时探测只能查「已知名字」，新增的任意泄漏名查不到 —— 两者互补。
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        # 剥掉注释再扫 —— 文档/注释里出现 `window.x = ...` 这类示例是正常的
        code = re.sub(r"/\*.*?\*/", "", src, flags=re.S)
        code = re.sub(r"(?m)^\s*//.*$", "", code)
        code = re.sub(r"(?m)//\s.*$", "", code)
        assigns = re.findall(
            r'\b(?:window|globalThis)\.([A-Za-z_$][\w$]*)\s*=(?!=)', code
        )
        # Object.defineProperty(globalThis, "NAME", ...) 是允许的显式导出形态
        defined = re.findall(
            r'Object\.defineProperty\(\s*(?:window|globalThis)\s*,\s*["\']([^"\']+)["\']', code
        )
        unexpected = sorted(set(assigns) - set(defined))
        self.assertEqual(
            unexpected, [],
            f"脚本里出现了对 window/globalThis 的直接赋值: {unexpected}。"
            "IIFE 的意义就是不往外挂东西；若确需暴露，用 Object.defineProperty 并在此登记",
        )

        out = subprocess.run(
            [node, "-e", probe, str(dist)],
            capture_output=True, text=True, timeout=120, cwd=ROOT,
        )
        stdout = (out.stdout or "").strip()
        self.assertIn(
            "NONE_LEAKED", stdout,
            f"内部符号泄漏到了全局（输出: {stdout[:200] or out.stderr[:200]}）。"
            "检查是否有人在 IIFE 内写了 `window.xxx = ...`，"
            "或某个声明被写到了 IIFE 之外",
        )

    def test_script_runs_in_javascriptcore(self):
        """脚本必须在 **JavaScriptCore**（WKWebView 的真实引擎）里执行无异常。

        ## 为什么 Chrome 通过还不够

        `dist_render_check.py` 跑的是 Blink；App 内嵌的是 WKWebView，引擎是
        JavaScriptCore。两个引擎在语法覆盖与内置对象上有差异。

        2026-11-30 屏幕锁定期间真机验证被阻断，只剩 Chrome 这一层 ——
        补上 JSC 这一层后，即使屏幕不可用也能证明「脚本在真机引擎里跑得通」。

        ## 边界

        只验证引擎级执行，不含 DOM 渲染与 IPC。真机验收仍不可替代。
        """
        # JavaScriptCore 是 Apple 平台的引擎（WKWebView 用的就是它）。
        # Linux/Windows runner 上即便装了 swift 也没有 JSC 运行时，
        # 此前只判 `which("swift")` 会在 Linux CI 上误入执行分支并失败。
        if sys.platform != "darwin":
            self.skipTest("JavaScriptCore 检查仅在 macOS 上执行")
        if not shutil.which("swift"):
            self.skipTest("未安装 swift，跳过 JavaScriptCore 检查")
        dist = ROOT / "gui" / "dist" / "app.js"
        if not dist.exists():
            self.skipTest("gui/dist/app.js 尚未构建")

        proc = subprocess.run(
            [sys.executable, str(ROOT / "tools" / "jsc_smoke.py")],
            capture_output=True, text=True, timeout=300, cwd=ROOT,
        )
        self.assertEqual(
            proc.returncode, 0,
            f"脚本在 JavaScriptCore 中执行失败：\n"
            f"{(proc.stdout or '')[-500:]}{(proc.stderr or '')[-500:]}",
        )

    def test_duplicate_functions_do_not_grow(self):
        """同名覆盖不得增加 —— 这是会导致「静默失效 + 全绿」的缺陷类型。"""
        self.assertLessEqual(
            self.counts["duplicate_functions"], BASELINE["duplicate_functions"],
            "新增了同名函数覆盖。后定义会静默覆盖前定义，"
            "功能不生效但测试可能全绿（参见 commit c7b4309 的事故）",
        )


class PaddingAliasTest(unittest.TestCase):
    """迁移垫片必须被显式登记，且数量只减不增。

    垫片是「先搬实现、顶层留别名」的产物（见 G1 计划 §三 批次 1）。
    它们让 817 处调用点零改动，但也意味着**两套访问路径并存** ——
    必须防止它们永久留下：批次 8 要求收敛为显式解构。
    """

    # 已登记的垫片。批次 8 应收敛为显式解构 / 直接访问 SMS.xxx。
    ALLOWED = {
        # 批次 1（L0）
        "$", "escapeHtml", "stripAnsi", "loadStore", "saveStore",
        # 批次 2（L1 函数，体已迁入 SMS.ui）
        "showBanner", "mountModal", "closeModal", "modalNotice", "confirmModal",
        "cliErrDetail", "cliFailLines", "setBusyProgress", "hideBusy",
    }
    MAX_COUNT = len(ALLOWED)

    def test_padding_aliases_are_registered(self):
        data = json.loads(subprocess.run(
            [sys.executable, str(TOOL), "--json"],
            capture_output=True, text=True, cwd=ROOT, timeout=60,
        ).stdout)
        pads = set(data["padding_aliases"])
        unexpected = pads - self.ALLOWED
        self.assertEqual(
            unexpected, set(),
            f"出现了未登记的顶层垫片: {sorted(unexpected)}。"
            "新增垫片需先加进本测试的 ALLOWED 并说明理由",
        )

    def test_padding_alias_count_does_not_grow(self):
        data = json.loads(subprocess.run(
            [sys.executable, str(TOOL), "--json"],
            capture_output=True, text=True, cwd=ROOT, timeout=60,
        ).stdout)
        self.assertLessEqual(
            data["counts"]["padding_aliases"], self.MAX_COUNT,
            "垫片数量增长。迁移应把符号搬进 SMS 而不是新增别名",
        )


class DuplicateFunctionsTest(unittest.TestCase):
    """同名覆盖必须保持为零（2026-11-30 已从 2 修到 0）。

    ## 原本的两处

    `renderEndpointStatus()` 内同时存在两份 `loadMarketSources` 与两份
    `renderMarketSources`，是**两套不同用途的实现**：

    | | 全量检查区的探针 | 设置页的「市场源」卡片 |
    |---|---|---|
    | CLI | `--market sources` | `--list-market-sources` |
    | 数据 | `MARKET_DATA.sources` | `_marketSourcesData` |
    | DOM | `#market-sources` | `#market-sources-body` |

    同作用域下后定义覆盖前者，于是**全量检查区的市场源永远不渲染**，
    而它的并发守卫与「只列可用源」过滤也一并失效。已把前者改名为
    `loadProbeMarketSources` / `renderProbeMarketSources`，两套各司其职。

    ## 为什么必须由机器守

    覆盖是静默的：两套实现都能通过语法检查，调用点也「看起来有函数」，
    只有运行时行为不对。项目此前在测试侧吃过一次（commit c7b4309：
    两个同名测试类，3 个用例从未执行而本地与 CI 一直绿灯）。
    """

    def test_duplicate_functions_stay_at_zero(self):
        data = json.loads(subprocess.run(
            [sys.executable, str(TOOL), "--json"],
            capture_output=True, text=True, cwd=ROOT, timeout=60,
        ).stdout)
        self.assertEqual(
            data["duplicate_functions"], {},
            f"存在同名函数覆盖（后定义会静默覆盖前定义）: "
            f"{list(data['duplicate_functions'])}",
        )

    def test_market_source_pairs_are_distinct(self):
        """两套市场源函数必须各自唯一且名字不同 —— 防复制粘贴再引入覆盖。"""
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        for name in ("loadMarketSources", "renderMarketSources",
                     "loadProbeMarketSources", "renderProbeMarketSources"):
            with self.subTest(name=name):
                self.assertEqual(
                    len(re.findall(rf"function {name}\(", src)), 1,
                    f"{name} 应恰好一处定义",
                )


if __name__ == "__main__":
    unittest.main()
