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

    def test_no_emoji_marks(self):
        """状态标记用文字，不用 ✓ ✗（项目规范）。"""
        self.assertIn('{ ok: "OK", warn: "注意", fail: "错误" }', self.HTML)

    def test_report_copyable(self):
        """报告要能一键复制 —— 用户求助时比口头描述准确。"""
        self.assertIn("diagCopy", self.HTML)
        self.assertIn("诊断报告已复制到剪贴板", self.HTML)
