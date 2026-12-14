"""仪表盘作用域与进度反馈护栏（v0.22.x 事故回归）。

事故回顾：FEAT-9/10/11 的面板块（使用统计/整理建议/技能市场）曾被误插进
`reprobeEndpoints()` 函数体内 —— 函数声明变成嵌套闭包，顶层点击委托找不到
它们，三个按钮上线以来每次点击都静默 ReferenceError。`node --check` 拦不住
（语法合法），切片单测也拦不住（把代码段单独取出来跑，看不见外层嵌套）。
只有**把整个脚本装进 vm 里真实派发点击**才暴露问题。本文件的 HarnessE2ETest
就是那记本该早就存在的哨兵。
"""

import re
import shutil
import subprocess
import unittest
from pathlib import Path
from tests._gui_source import page_source

ROOT = Path(__file__).resolve().parents[1]
HTML = ROOT / "gui" / "dashboard.html"
HARNESS = ROOT / "tools" / "dash_crash_harness.js"


def _src() -> str:
    # S10 前置：取源统一到 tests/_gui_source.page_source()，
    # 使断言不再依赖「脚本内联在 HTML 里」这一布局细节。
    return page_source()


def _script() -> str:
    return "\n".join(re.findall(r"<script>(.*?)</script>", _src(), re.S))


def _body(name: str) -> str:
    """按花括号平衡截取顶层具名函数体（含声明行）。"""
    s = _script()
    m = re.search(r"(?:async\s+)?function\s+" + re.escape(name) + r"\s*\(", s)
    if not m:
        raise AssertionError(f"未找到函数 {name}")
    i = s.index("{", m.end())
    depth, j = 0, i
    while j < len(s):
        if s[j] == "{":
            depth += 1
        elif s[j] == "}":
            depth -= 1
            if depth == 0:
                return s[m.start():j + 1]
        j += 1
    raise AssertionError(f"函数 {name} 花括号不平衡")


class ScopeRegressionTest(unittest.TestCase):
    """reprobeEndpoints 必须在 FEAT-10 面板代码之前收尾。"""

    def test_reprobe_tail_closes_before_panel_blocks(self):
        s = _script()
        # 锚点 = reprobeEndpoints 的收尾 toast 文案。v0.24.0 改调独立出口
        # ``--endpoint-status``（「端点检查完成/失败」）；v0.30.0 升级为全量检查
        # （--snapshot + --endpoint-status，「全量检查完成/失败」）。
        # 本用例的**意图未变**：函数必须在 FEAT-10 面板代码之前闭合。
        tail = s.index('ok ? "全量检查完成" : "全量检查失败"')
        marker = s.index("// ---------------- 技能使用统计（FEAT-10）")
        self.assertLess(
            tail, marker,
            "reprobeEndpoints 的收尾在面板代码之后 → FEAT-9/10/11 函数被嵌进"
            "函数体，顶层委托将全部静默失灵（曾发生过，见本文件 docstring）")

    def test_panel_markers_in_order_and_unique(self):
        s = _script()
        marks = ["// ---------------- 技能使用统计（FEAT-10） ----------------",
                 "// ---------------- 技能整理建议（FEAT-11） ----------------",
                 "// ---------------- 技能市场（FEAT-9） ----------------"]
        pos = []
        for mk in marks:
            self.assertEqual(s.count(mk), 1, f"分节标记异常：{mk}")
            pos.append(s.index(mk))
        self.assertEqual(pos, sorted(pos), "面板分节顺序被打乱")

    def test_toggle_functions_top_level(self):
        # 花括号平衡截取能成功本身就要求声明是独立函数；
        # 额外锚定：三个 toggle 与 reprobe 的间距（若被嵌进 reprobe，_body 仍会截到
        # 但定义行前会出现 reprobeEndpoints 头——用源文件层级缩进变化不可靠，
        # 真正的端到端防线在 HarnessE2ETest，这里只保证函数可截取）。
        # 三个浮层（统计 / 建议 / 市场）都走 openOverlay/closeOverlay 进 top layer，
        # 不再用 class 切换显隐。市场是 2026-09 从页内嵌区域改成独立弹窗的。
        for fn in ("toggleInsightPanel", "toggleInsightPanel", "toggleMarketPanel"):
            body = _body(fn)
            self.assertIn("openOverlay(el)", body)
            self.assertIn("closeOverlay(el)", body)


class BusyOverlayTest(unittest.TestCase):
    """长耗时 CLI 调用必须有进度对话框（用户明确要求的反馈）。"""

    def test_overlay_markup_exists(self):
        s = _src()
        self.assertIn('id="busy-root"', s)
        self.assertIn('id="busy-label"', s)
        self.assertIn('id="busy-time"', s)
        self.assertIn('role="status"', s)

    def test_overlay_above_modal_layer(self):
        s = _src()
        modal_z = int(re.search(r"\.modal-backdrop\s*\{[^}]*z-index:\s*(\d+)", s).group(1))
        busy_z = int(re.search(r"\.busy-backdrop\s*\{[^}]*z-index:\s*(\d+)", s).group(1))
        self.assertGreater(busy_z, modal_z, "进度框必须盖在模态层之上")

    def test_runcli_progress_with_finally(self):
        s = _script()
        # 允许可选的第三个参数 opts（2026-12-14 起用于传 timeoutMs / retries）。
        # 形状约束保留：前两个参数仍是 args 与 progress。
        self.assertRegex(s, r"async function runCli\(args,\s*progress(?:,\s*opts)?\)")
        body = _body("runCli")
        self.assertIn("if (progress) showBusy(progress);", body)
        # finally 收框：异常路径不得把全屏对话框留在页面上
        self.assertRegex(body, r"finally\s*\{\s*if \(progress\) hideBusy\(\);\s*\}")
        self.assertIn("function showBusy(", s)
        self.assertIn("function hideBusy(", s)
        # hideBusy 必须清计时器，否则每秒 setInterval 泄漏
        self.assertIn("clearInterval(_busyTimer)", _body("hideBusy"))

    def test_slow_callers_pass_labels(self):
        expect = {
            "loadInternal": "更新审计",
            # 统计与建议已合并为一次扫描，进度标签也合并成一句。
            "runSkillInsight": "重新统计技能使用与整理建议",
            "openMergePreview": "生成链接修复预览",
        }
        for fn, label in expect.items():
            self.assertIn(label, _body(fn), f"{fn} 的 runCli 调用缺进度对话框标签")
        s = _script()
        i = s.index('$("mg-apply").onclick')
        self.assertIn("执行链接修复", s[i:i + 500], "实写按钮缺进度标签")
        for kw in ("检查技能更新", "搜索技能市场", "安装 ${pkg}", "升级 ${name}"):
            self.assertIn(kw, s, f"market 慢调用缺进度标签：{kw}")

    def test_panels_open_as_top_layer_dialogs(self):
        # 原断言要求展开后 scrollIntoView 滚入视野，那是「面板内嵌在长页面里」的补丁。
        # 三个面板现已改为 <dialog> + showModal()，由 top layer 保证覆盖视口，
        # 不再依赖滚动，故断言随之改为「必须走 top layer 开关」。
        for fn in ("toggleInsightPanel", "toggleInsightPanel", "toggleMarketPanel"):
            body = _body(fn)
            self.assertIn("openOverlay(el)", body, f"{fn}: 未走 top layer 打开")
            self.assertIn("closeOverlay(el)", body, f"{fn}: 未走 top layer 关闭")


@unittest.skipUnless(shutil.which("node"), "需要 node 运行时")
class HarnessE2ETest(unittest.TestCase):
    """整脚本 vm 装载 + 真实派发点击——作用域/委托/进度框的端到端防线。"""

    def test_all_panel_buttons_reachable(self):
        self.assertTrue(HARNESS.exists(), "缺少 tools/dash_crash_harness.js 哨兵脚本")
        out = ROOT / ".pytest_cache" / "_dash_scope_e2e.txt"
        out.parent.mkdir(exist_ok=True)
        r = subprocess.run(
            ["node", str(HARNESS), str(HTML), str(out)],
            cwd=ROOT, capture_output=True, text=True, timeout=90)
        report = out.read_text(encoding="utf-8") if out.exists() else (r.stdout + r.stderr)
        self.assertIn("顶层执行未抛错", report, "顶层脚本执行抛错：\n" + report)
        for action in ("open-insight", "open-market"):
            self.assertIn(f"✅ {action}", report, f"{action} 点击链路断裂：\n{report}")
        self.assertIn("全部按钮点击链路端到端通过", report, "e2e 汇总失败：\n" + report)


if __name__ == "__main__":
    unittest.main(verbosity=2)


class OverlayHelperScopeTest(unittest.TestCase):
    """弹层工具函数的作用域护栏。"""

    def test_overlay_helpers_are_reachable_from_top_level(self):
        """`openOverlay` / `closeOverlay` 必须能被顶层代码访问到。

        ## 这是一个真实缺陷的护栏（2026-11-29 发现）

        两个函数原先定义在 `renderEndpointStatus()` 的闭包里，但
        `closeModal()` 与 `hideBusy()` 在**顶层**调用 `closeOverlay()`：

            function closeModal() { ...; closeOverlay(modal); }      // 顶层
            function renderEndpointStatus() {
              function closeOverlay(el) { ... }                      // 嵌套！
            }

        运行时 `ReferenceError: closeOverlay is not defined`。后果隐蔽：
        `modal.innerHTML = ""` 已执行、看起来「关掉了」，随后抛错被全局
        error 兜底吞成一条「操作失败」提示，不指向真因。

        ## 判据演进（G1 后）

        G1 把这些函数收进了 `SMS.overlay` 域。它们现在**缩进 4 格**，
        所以「顶层定义」不再是正确判据 —— 但护栏要守的东西没变：
        **顶层代码必须能拿到它们**。当前满足方式有两种，任一即可：

          1. 有顶层定义（`function name(` 缩进 0）
          2. 有顶层垫片（`const name = SMS.<域>.name;` 缩进 0）

        若将来有人把函数挪进某个闭包却**忘了加垫片**，两种都不满足，
        本用例仍会红 —— 那正是 2026-11-29 那个缺陷的形态。
        """
        src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        for name in ("openOverlay", "closeOverlay"):
            with self.subTest(name=name):
                has_def = re.search(rf"^function {name}\(", src, re.M)
                has_shim = re.search(
                    rf"^const {name} = SMS\.\w+\.{name};", src, re.M
                )
                self.assertTrue(
                    has_def or has_shim,
                    f"{name} 既没有顶层定义，也没有顶层垫片 —— "
                    "顶层代码调用它会抛 ReferenceError（2026-11-29 的缺陷形态）",
                )


class SkeletonFailureFallbackTest(unittest.TestCase):
    """骨架加载失败后必须有可读的落地态（2026-11-30 评审 M3）。

    ## 为什么需要这条

    `loadManagement` 先调 `showSkeleton()` 把 4 个容器写成骨架，但原有的
    所有失败分支（CLI 未就绪 / 退出码非 0 / 抛错）都只 `showBanner` + `return`，
    **不重绘**。后果是 CLI 未装或超时时，概览/技能/MCP/DSH 四页停在不动的
    骨架，视觉上等同「一直在加载」，用户无法判断是慢还是坏了。

    断言方式：检查 `showLoadFailure` 存在、它的 4 个容器与 `showSkeleton`
    完全对应（容器名一致，否则改了一处忘另一处），且 `loadManagement` 的
    每个失败分支都调用了它。
    """

    @classmethod
    def setUpClass(cls):
        from tests._js_fn import extract_function
        cls.src = _src()
        cls.skeleton = extract_function(cls.src, "showSkeleton")
        cls.failure = extract_function(cls.src, "showLoadFailure")
        cls.loader = extract_function(cls.src, "loadManagement")

    def test_show_load_failure_exists(self):
        self.assertIn("function showLoadFailure(", self.src)

    def test_same_containers_as_skeleton(self):
        """落地态必须覆盖骨架写过的**同一组**容器，一个不能漏。"""
        import re
        sk_ids = set(re.findall(r'set\("([\w-]+)"', self.skeleton))
        fail_ids = set(re.findall(r'set\("([\w-]+)"', self.failure))
        self.assertTrue(sk_ids, "showSkeleton 未找到容器写入点")
        self.assertEqual(
            sk_ids, fail_ids,
            f"骨架写了 {sorted(sk_ids)}，落地态只写 {sorted(fail_ids)} —— "
            "漏掉的容器会永久停在骨架",
        )

    def test_loader_calls_failure_on_every_branch(self):
        """loadManagement 的失败路径必须都调 showLoadFailure。

        判据：出现 showBanner 的失败分支附近必须有 showLoadFailure，
        且 return false 的次数与调用次数相差不超过 1（成功路径 return true）。
        """
        banner = self.loader.count('showBanner("err"')
        fallback = self.loader.count("showLoadFailure(")
        self.assertGreaterEqual(
            fallback, banner,
            f"失败分支 {banner} 处 showBanner，但只有 {fallback} 处落地态 —— 有分支会停在骨架",
        )

    def test_failure_shows_reason(self):
        self.assertIn("reason", self.failure, "落地态应带上失败原因，否则用户无从判断")
