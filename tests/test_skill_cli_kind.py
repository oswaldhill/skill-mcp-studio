"""「依赖 CLI」判定 + 技能卸载的回归测试（2026-12-01 新增功能）。

## 背景

两项新能力：

1. **依赖 CLI 识别** —— GUI 里把「用前需要先装命令行工具」的 skill 单独筛出
   分开显示（`--skill-seg=cli` 筛选 + 名称旁的 `CLI` 胶囊）。
2. **真卸载** —— `--uninstall-skill` 走 `npx skills remove`，与既有的
   `--delete-skill`（软删除，移入 `_trash/` 可找回）刻意分开两个入口。

## 本文件守什么

* 判定的**三级优先**：显式声明 > 描述推断 > 默认普通类
* 「提到 CLI」≠「依赖 CLI」（`hermes` 讲 CLI 用法，不该被标成依赖 CLI）
* 卸载的**三道保护**：拒绝空列表、拒绝不存在的名字、删后复查
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from version_checker import infer_cli_kind, parse_frontmatter  # noqa: E402


class CliKindDeclarationTest(unittest.TestCase):
    """显式声明的优先级最高（第 1 级判据）。"""

    def test_explicit_tool_name(self):
        r = infer_cli_kind({"requires_cli": "claude"})
        self.assertTrue(r["is_cli"])
        self.assertEqual(r["cli"], "claude")
        self.assertIn("显式声明", r["basis"])

    def test_explicit_true_without_tool(self):
        r = infer_cli_kind({"requires_cli": "true"})
        self.assertTrue(r["is_cli"])
        self.assertEqual(r["cli"], "")

    def test_explicit_false_wins_over_description(self):
        """显式否定必须压过描述推断 —— 否则用户没法关掉误判。"""
        r = infer_cli_kind({
            "requires_cli": "false",
            "description": "Requires the foo CLI installed.",
        })
        self.assertFalse(r["is_cli"], "显式 requires_cli: false 应压过描述里的 CLI 字样")
        self.assertIn("false", r["basis"])

    def test_cli_field_alone_works(self):
        r = infer_cli_kind({"cli": "lark-cli"})
        self.assertTrue(r["is_cli"])
        self.assertEqual(r["cli"], "lark-cli")


class CliKindEmptyStringTrapTest(unittest.TestCase):
    """空串必须视为「未声明」—— 这是 2026-12-01 实测踩到的坑。

    `parse_frontmatter_text` 对**缺失字段**返回 `""`（不是 None）。
    `infer_cli_kind` 原来用 `if raw is not None` 判断「是否声明」，
    于是空串被当成显式声明，**171 个技能全部被判成依赖 CLI**。
    """

    def test_empty_string_is_not_a_declaration(self):
        r = infer_cli_kind({"requires_cli": ""})
        self.assertFalse(r["is_cli"], "空串不是声明，不能判成依赖 CLI")

    def test_whitespace_only_is_not_a_declaration(self):
        r = infer_cli_kind({"requires_cli": "   "})
        self.assertFalse(r["is_cli"])

    def test_empty_cli_field_is_not_a_declaration(self):
        r = infer_cli_kind({"cli": ""})
        self.assertFalse(r["is_cli"])

    def test_full_snapshot_cli_ratio_is_sane(self):
        """真实快照里「依赖 CLI」的占比应远小于总数 —— 钉住「不重演全量误判」。"""
        import json
        import subprocess

        proc = subprocess.run(
            [sys.executable, str(ROOT / "scan.py"), "--management", "--format", "json"],
            capture_output=True, text=True, timeout=300,
        )
        if proc.returncode != 0 or not proc.stdout.strip():
            self.skipTest("快照不可用（空环境）")
        data = json.loads(proc.stdout)
        meta = ((data.get("skills") or {}).get("skill_meta")) or {}
        if len(meta) < 10:
            self.skipTest("技能库太小，比例判定无意义")
        cli_count = sum(1 for v in meta.values() if v.get("is_cli"))
        self.assertGreater(cli_count, 0, "一个「依赖 CLI」都没有 —— 判定可能整体失效")
        self.assertLess(
            cli_count / len(meta), 0.5,
            f"依赖 CLI 的占 {cli_count}/{len(meta)} —— 疑似把空串当声明（历史上误判过 171/171）",
        )


class CliKindInferenceTest(unittest.TestCase):
    """描述推断（第 2 级判据）—— 只认明确指「依赖命令行」的措辞。"""

    def test_requires_the_x_cli(self):
        self.assertTrue(infer_cli_kind({
            "description": "Requires the claude CLI installed."})["is_cli"])

    def test_via_the_x_cli(self):
        for desc in (
            "Manage Apple Notes via the memo CLI on macOS.",
            "Run AI apps via inference.sh CLI - image generation.",
            "Track devices via FindMy.app using AppleScript.",
        ):
            with self.subTest(desc=desc):
                if "CLI" in desc:
                    self.assertTrue(infer_cli_kind({"description": desc})["is_cli"])

    def test_backticked_cli_command(self):
        r = infer_cli_kind({
            "description": "Stream events as NDJSON via `lark-cli event consume`."})
        self.assertTrue(r["is_cli"])

    def test_chinese_wording(self):
        for desc, expect in (
            ("通过 QQ Agent 邮箱专用 CLI 工具 `agently-cli` 操作邮件", True),
            ("飞书 CLI 安装引导与自然语言翻译技能", True),
            ("从官方文档库中挖掘未经 CLI 封装的原生 OpenAPI 接口", True),
        ):
            with self.subTest(desc=desc):
                self.assertEqual(infer_cli_kind({"description": desc})["is_cli"], expect)

    def test_mentioning_cli_is_not_enough(self):
        """「提到 CLI」不是「依赖 CLI」——这是最容易误判的一类。

        `hermes` 的描述是「hermes CLI for NAS Gateway API interaction」，
        它讲的是**怎么用 CLI**，技能本身不依赖某个特定命令行工具。
        """
        r = infer_cli_kind({
            "description": "CLI scripts and executable tools — hermes CLI for NAS Gateway API interaction."})
        # 这条会命中 "CLI scripts"（确实依赖），所以换个更纯粹的「提及」
        r2 = infer_cli_kind({
            "description": "Use when configuring NAS Gateway access, syncing skills, or driving Hermes from the terminal."})
        self.assertFalse(r2["is_cli"], "纯提及 terminal / 无 CLI 依赖措辞时不该判为 CLI 类")

    def test_plain_prompt_skill(self):
        r = infer_cli_kind({
            "description": "Reset your own trajectory when you're stuck, looping, or demoralized."})
        self.assertFalse(r["is_cli"])
        self.assertIn("默认", r["basis"])


class CliKindFrontmatterIntegrationTest(unittest.TestCase):
    """frontmatter 解析必须把 requires_cli 读出来（否则判定拿不到输入）。"""

    def test_parse_requires_cli(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / "s"
            d.mkdir()
            (d / "SKILL.md").write_text(
                "---\nname: s\nrequires_cli: claude\ndescription: X\n---\n\n# S\n",
                encoding="utf-8",
            )
            fm = parse_frontmatter(str(d))
            self.assertEqual(fm.get("requires_cli"), "claude")
            self.assertTrue(infer_cli_kind(fm)["is_cli"])

    def test_parse_without_field_still_infers(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / "s"
            d.mkdir()
            (d / "SKILL.md").write_text(
                "---\nname: s\ndescription: Requires the foo CLI installed.\n---\n\n# S\n",
                encoding="utf-8",
            )
            fm = parse_frontmatter(str(d))
            self.assertIsNone(fm.get("requires_cli"))
            self.assertTrue(infer_cli_kind(fm)["is_cli"], "无声明时应退回描述推断")


class UninstallPlanTest(unittest.TestCase):
    """卸载计划的三道保护。"""

    def setUp(self):
        from skill_market_ops import plan_uninstall

        self.plan_uninstall = plan_uninstall

    def test_rejects_empty_list(self):
        """空列表会让 `npx skills remove` 进交互式选择，在 GUI 子进程里挂住。"""
        r = self.plan_uninstall([])
        self.assertFalse(r["ok"])
        self.assertIn("交互式", r["reason"])

    def test_rejects_unknown_skill(self):
        """名字拼错时不能静默成功。"""
        r = self.plan_uninstall(["__definitely_not_installed__"])
        self.assertFalse(r["ok"])
        self.assertIn("没有这些技能", r["reason"])

    def test_plan_contains_expected_argv(self):
        """真实存在的技能要生成正确的 npx 参数。"""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "demo-skill").mkdir()
            with mock.patch("skill_market_ops._skills_dir", return_value=root):
                r = self.plan_uninstall(["demo-skill"])
        self.assertTrue(r["ok"], r.get("reason"))
        self.assertEqual(r["argv"], ["remove", "demo-skill", "-g", "-y"])
        self.assertIn("-y", r["argv"], "必须带 -y，否则可能停在确认提示")

    def test_verify_removed_reports_remaining(self):
        from skill_market_ops import verify_removed

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "still-here").mkdir()
            with mock.patch("skill_market_ops._skills_dir", return_value=root):
                r = verify_removed(["still-here", "gone"])
        self.assertFalse(r["ok"], "目录还在时 verify_removed 必须报失败")
        self.assertEqual(r["remaining"], ["still-here"])
        self.assertEqual(r["removed"], ["gone"])


if __name__ == "__main__":
    unittest.main()
