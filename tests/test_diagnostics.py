"""诊断功能（2026-12-08 用户要求「任何情况下都能快速诊断」）。

## 为什么这件事需要专门测试

用户的原话是硬约束：**任何情况下**。而「诊断功能本身坏了」是最难查的
故障 —— 它恰好在最需要它的时候失灵。

所以这里的测试重点不是「结果对不对」，而是：

1. **单层崩溃不拖垮整体** —— 任一层抛异常，其余层仍出结果
2. **不依赖被诊断对象** —— CLI 缺失时宿主层与前端层仍工作
3. **有超时** —— 内置 CLI 启动要 7 秒，损坏时会无限挂起
4. **有可执行的修复建议** —— 只报「出错了」等于没诊断
"""

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

import diagnostics  # noqa: E402


class DiagnosticsRobustnessTest(unittest.TestCase):
    """诊断本身的健壮性。"""

    def test_run_never_raises(self):
        """整轮诊断不得抛异常（最坏也该返回结构化结果）。"""
        r = diagnostics.run()
        self.assertIn("verdict", r)
        self.assertIn("checks", r)
        self.assertIsInstance(r["checks"], list)
        self.assertGreater(len(r["checks"]), 5, "检查项太少，可能整层失败了")

    def test_layer_failure_is_isolated(self):
        """某层抛异常时，其余层仍出结果（核心不变量）。"""
        orig = diagnostics._business_checks

        def boom():
            raise RuntimeError("模拟业务层崩溃")

        diagnostics._business_checks = boom
        try:
            r = diagnostics.run()
        finally:
            diagnostics._business_checks = orig

        # 业务层应记为失败
        biz = [c for c in r["checks"] if c.get("layer") == "L4 业务"]
        self.assertTrue(biz)
        self.assertEqual(biz[0]["level"], "fail")
        self.assertIn("模拟业务层崩溃", biz[0]["detail"])
        # 其余层仍在
        layers = {c.get("layer") for c in r["checks"]}
        self.assertIn("L1 环境", layers)
        self.assertIn("L2 资源", layers)

    def test_every_check_has_level_and_layer(self):
        """每项检查都要有 level 与 layer，否则前端无法归类渲染。"""
        r = diagnostics.run()
        for c in r["checks"]:
            with self.subTest(id=c.get("id")):
                self.assertIn(c["level"], ("ok", "warn", "fail"))
                self.assertTrue(c.get("layer"))
                self.assertTrue(c.get("title"))

    def test_first_action_points_at_a_problem(self):
        """有问题时 `first_action` 必须指向真实的失败/提醒项。"""
        r = diagnostics.run()
        bad = [c for c in r["checks"] if c["level"] in ("fail", "warn")]
        if not bad:
            self.assertIsNone(r["first_action"], "全绿时不该有先修项")
            return
        fa = r["first_action"]
        self.assertIsNotNone(fa)
        self.assertTrue(any(c["title"] == fa["title"] for c in bad),
                        "先修项必须是列表里真实存在的那一项")


class DiagnosticsCoverageTest(unittest.TestCase):
    """覆盖真实踩过的故障类型。"""

    SRC = (ROOT / "core" / "diagnostics.py").read_text(encoding="utf-8")

    def test_checks_locale(self):
        """语言包缺失 → 界面变裸键名（真实踩过）。"""
        self.assertIn("res.locale", self.SRC)
        self.assertIn("zh.json", self.SRC)

    def test_checks_config_parse(self):
        """配置损坏 → 数据读不出（真实踩过）。"""
        self.assertIn("cfg.file", self.SRC)
        self.assertIn("YAML 解析失败", self.SRC)

    def test_checks_writable(self):
        """数据目录不可写 → 配置改了不生效（真实踩过）。"""
        self.assertIn("cfg.writable", self.SRC)

    def test_checks_version(self):
        """version.json 缺失 → 版本显示 0.0.0（真实踩过）。"""
        self.assertIn("res.version", self.SRC)

    def test_fix_is_actionable(self):
        """修复建议要具体到能照做，不能只说「出错了」。"""
        r = diagnostics.run()
        bad = [c for c in r["checks"] if c["level"] in ("fail", "warn")]
        with_fix = [c for c in bad if c.get("fix")]
        # 允许个别项无建议（如纯信息性提醒），但多数要有
        if bad:
            self.assertGreaterEqual(
                len(with_fix), max(1, len(bad) // 2),
                f"{len(bad)} 个问题里只有 {len(with_fix)} 个给了修复建议")


class DiagnosticsThreeLayerTest(unittest.TestCase):
    """三层架构：Rust / CLI / 前端各自独立。"""

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
    RUST = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")

    def test_rust_layer_exists(self):
        """宿主层不依赖 Python，必须存在于 Rust 侧。"""
        self.assertIn("fn diagnose_env", self.RUST)
        self.assertIn("diagnose_env", self.RUST)

    def test_rust_has_timeout(self):
        """宿主层必须限时（内置 CLI 启动 7 秒，损坏时会挂死）。"""
        self.assertIn("run_with_timeout", self.RUST)
        self.assertIn("Duration::from_secs", self.RUST)

    def test_frontend_has_timeout(self):
        """前端三层都套超时 —— 诊断自己不能卡住。"""
        self.assertIn("withTimeout", self.HTML)
        # 三层各自的调用点
        for layer in ("R 宿主", "P 诊断", "W 界面"):
            with self.subTest(layer=layer):
                self.assertIn(layer, self.HTML)

    def test_frontend_ui_selfcheck(self):
        """前端自查要覆盖 DOM 容器与 i18n —— CLI 看不到这些。"""
        self.assertIn("diagCollectUi", self.HTML)
        self.assertIn("页面容器", self.HTML)
        self.assertIn("语言包", self.HTML)

    def test_cli_flag_allowlisted(self):
        """`--diagnose` 必须在 run_cli 白名单里，否则界面点不动。"""
        self.assertIn('"--diagnose"', self.RUST)

    def test_js_errors_captured(self):
        """JS 运行期错误要留档（模板字符串语法错只在运行时暴露）。"""
        self.assertIn("unhandledrejection", self.HTML)
        self.assertIn("_JS_ERRORS", self.HTML)
        # 但不得污染 window
        self.assertNotIn("window.__DSH_JS_ERRORS", self.HTML)

    def test_status_uses_dots_not_text(self):
        """状态用固定尺寸圆点，不用文字标记。

        ## 演进

        | 版本 | 做法 | 结果 |
        |---|---|---|
        | 1 | `✓ / ! / ✗` 符号 | 违反项目「不用装饰性符号」规范 |
        | 2 | `OK / 注意 / 错误` 文字 | **列宽 1.1rem 装不下两个中文字，被挤成两行** |
        | 3 | 0.5rem 圆点 + 父级着色 | 尺寸固定，永不换行 |

        第 2 版是用户截图直接指出的问题。
        """
        self.assertIn("diag-dot", self.HTML)
        # 圆点尺寸固定
        i = self.HTML.index(".diag-dot {")
        seg = self.HTML[i:i + 200]
        self.assertIn("width: 0.5rem", seg)
        self.assertIn("border-radius: var(--r-pill)", seg)

    def test_report_copyable(self):
        """报告要能一键复制 —— 用户求助时比口头描述准确。"""
        self.assertIn("diagCopy", self.HTML)
        self.assertIn("诊断报告已复制到剪贴板", self.HTML)


class DiagnosticsLayoutTest(unittest.TestCase):
    """诊断结果的排版（2026-12-08 用户第二次反馈「布局不严谨」）。

    ## 用户指出的问题

    1. 诊断卡片与下方「外观」卡片没有间隔
    2. 13 项平铺，层级名重复十几次，扫视成本高
    3. 修复建议跨列飘在下面，与所属项对不齐
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_uses_settings_card_class(self):
        """必须用 `.settings-card`（自带底部间距），不是通用 `.card`。"""
        i = self.HTML.index("const _diagnoseCard")
        seg = self.HTML[i:i + 200]
        self.assertIn('class="settings-card"', seg,
                      "用 .card 会紧贴下一个卡片（用户实际反馈过）")

    def test_results_grouped_by_layer(self):
        """结果按层分组渲染，而不是平铺。"""
        self.assertIn("diag-group", self.HTML)
        self.assertIn("groups", self.HTML)
        # 组内有排序：fail 优先
        self.assertIn("rank", self.HTML)

    def test_two_line_row_layout(self):
        """单项是「主行 + 修复行」两行，修复建议与所属项对齐。"""
        i = self.HTML.index(".diag-row {")
        seg = self.HTML[i:i + 400]
        self.assertIn("grid-template-columns", seg)
        # fix 跨到第三列（与 val 同列）
        j = self.HTML.index(".diag-fix {")
        seg2 = self.HTML[j:j + 200]
        self.assertIn("grid-column: 3", seg2)


class ManagementDshBlockTest(unittest.TestCase):
    """`--management` 快照必须带 DSH 块（2026-12-09）。

    ## 为什么要这条

    DSH 数据原来只在 `--dsh-plugins` 命令里，`--management` 的返回
    根本没有 dsh 相关字段。我查「DSH 插件有几个」时拿一个永远为空的
    字段当证据，得出「插件没装」的错误结论 —— 而用户机器上装了 3 个、
    全部 enabled。

    单元测试锁不住「我读错了字段」，但锁得住「字段必须存在且内容正确」。
    """

    def test_management_payload_has_dsh_block(self):
        import sys
        from pathlib import Path as _P
        sys.path.insert(0, str(_P(__file__).resolve().parents[1] / "core"))
        from management_snapshot import build_management_snapshot
        from scanner import load_config

        cfg = load_config()
        snap = build_management_snapshot(cfg, config_path="")
        self.assertIn("dsh", snap, "--management 必须带 dsh 块")
        dsh = snap["dsh"]
        self.assertIn("profiles", dsh)
        self.assertIn("summary", dsh)

    def test_dsh_block_registered_in_only_blocks(self):
        """`--only dsh` 必须被接受，不能报「未知块名」。"""
        import sys
        from pathlib import Path as _P
        sys.path.insert(0, str(_P(__file__).resolve().parents[1] / "core"))
        from management_snapshot import parse_only

        self.assertIn("dsh", parse_only("dsh"))
