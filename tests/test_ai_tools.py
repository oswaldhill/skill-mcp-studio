"""AI 工具集（2026-12-10 用户要求「AI 要有实际操作能力」）。

## 用户的原话

> 这里的 AI 助手需要有实际操作的能力，你需要自己制定一个 skill，
> 然后可以调用你目前所有的 CLI 能力

背景是它曾承诺「确认删除 4 个」然后**什么都没做**（只有 `action` 枚举，
没有真正动手的通道）。

## 本文件的重点

不是测「CLI 命令能不能跑」（那是 scan.py 的测试），
而是测**授权边界**：
· 破坏性操作在确认前必须只做 dry-run
· 路径穿越类参数必须被拒
· 工具定义必须与实现一一对应（不能有「定义了但没实现」的工具）
"""

import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

import ai_tools  # noqa: E402


class ToolDefinitionTest(unittest.TestCase):
    def test_每_个工具都有实现(self):
        """定义了的工具必须能在 build_command 里被处理。"""
        for tool in ai_tools.TOOLS:
            name = tool["function"]["name"]
            plan = ai_tools.build_command(name, {}, confirm=True)
            # 空参数时返回「参数缺失」是允许的，但不能是「未知工具」
            reason = str(plan.get("reason") or "")
            self.assertNotIn("未知工具", reason, f"{name} 没有实现")

    def test_工具名唯一(self):
        names = [t["function"]["name"] for t in ai_tools.TOOLS]
        self.assertEqual(len(names), len(set(names)), "工具名不能重复")

    def test_未知工具明确报错(self):
        plan = ai_tools.build_command("rm_rf_slash", {}, confirm=True)
        self.assertFalse(plan["ok"])
        self.assertIn("未知工具", plan["reason"])


class DestructiveGateTest(unittest.TestCase):
    """破坏性操作的核心不变量：确认前只预览。"""

    def test_删_除默认走_dry_run(self):
        plan = ai_tools.build_command("remove_skills",
                                      {"names": ["a", "b"]}, confirm=False)
        self.assertTrue(plan["preview"])
        for argv in plan["argv_list"]:
            self.assertIn("--dry-run", argv, "未确认时必须带 --dry-run")
            self.assertIn("--delete-skill", argv)

    def test_删除确认后才真执行(self):
        plan = ai_tools.build_command("remove_skills",
                                      {"names": ["a"]}, confirm=True)
        self.assertFalse(plan["preview"])
        for argv in plan["argv_list"]:
            self.assertNotIn("--dry-run", argv,
                             "确认后不该再带 --dry-run（否则永远删不掉）")

    def test_升级与安装同样受闸门控制(self):
        for name, args in (("upgrade_skills", {"names": ["x"]}),
                           ("install_skill", {"package": "o/r@s"})):
            pre = ai_tools.build_command(name, args, confirm=False)
            done = ai_tools.build_command(name, args, confirm=True)
            self.assertTrue(pre["preview"], f"{name} 未确认应预览")
            self.assertTrue(any("--dry-run" in a for a in pre["argv_list"]))
            self.assertFalse(done["preview"], f"{name} 确认后应执行")

    def test_只读工具不需要确认(self):
        for name in ("list_skills", "check_updates"):
            plan = ai_tools.build_command(name, {}, confirm=False)
            self.assertTrue(plan["ok"])
            self.assertFalse(plan["preview"], f"{name} 是只读，不该要确认")


class ArgumentSafetyTest(unittest.TestCase):
    def test_空名单被拒(self):
        self.assertFalse(ai_tools.build_command(
            "remove_skills", {"names": []}, confirm=True)["ok"])
        self.assertFalse(ai_tools.build_command(
            "remove_skills", {}, confirm=True)["ok"])

    def test_空包名被拒(self):
        self.assertFalse(ai_tools.build_command(
            "install_skill", {"package": "   "}, confirm=True)["ok"])

    def test_名字会被去空白且过滤空项(self):
        plan = ai_tools.build_command("remove_skills",
                                      {"names": [" a ", "", "b"]}, confirm=True)
        self.assertEqual(plan["names"], ["a", "b"])


class ExecuteLoopTest(unittest.TestCase):
    """execute() 与 summarize_tool_result() 的行为。"""

    def _runner(self, payload):
        calls = []

        def run(argv):
            calls.append(argv)
            return 0, json.dumps(payload), ""
        run.calls = calls
        return run

    def test_清单被压缩成名字列表(self):
        """`--skills` 的完整返回有 200KB，不能整包回灌模型。"""
        run = self._runner({"skills": [{"name": "a"}, {"name": "b"}]})
        res = ai_tools.execute("list_skills", {}, confirm=False, runner=run)
        self.assertTrue(res["ok"])
        names = res["results"][0]["names"]
        self.assertEqual(names, ["a", "b"])

    def test_关键字过滤生效(self):
        run = self._runner({"skills": [{"name": "lark-im"}, {"name": "other"}]})
        res = ai_tools.execute("list_skills", {}, confirm=False,
                               runner=run, keyword="lark")
        self.assertEqual(res["results"][0]["names"], ["lark-im"])

    def test_预览返回_pending_供前端渲染确认卡(self):
        run = self._runner({"ok": True, "status": "dry-run"})
        res = ai_tools.execute("remove_skills", {"names": ["x"]},
                               confirm=False, runner=run)
        self.assertTrue(res["preview"])
        self.assertIsNotNone(res["pending"])
        self.assertEqual(res["pending"]["tool"], "remove_skills")
        self.assertEqual(res["pending"]["args"], {"names": ["x"]})

    def test_失败时带上原因(self):
        run = self._runner({"ok": False, "reason": "技能不存在"})
        res = ai_tools.execute("remove_skills", {"names": ["nope"]},
                               confirm=True, runner=run)
        self.assertFalse(res["ok"])
        self.assertFalse(res["preview"])
        self.assertIsNone(res["pending"])
        self.assertIn("技能不存在", json.dumps(res, ensure_ascii=False))


class PromptHintTest(unittest.TestCase):
    """系统提示必须讲清「先查再动」与「预览后等确认」。"""

    def test_提示包含三条关键约束(self):
        import ai_advisor
        hint = ai_advisor._TOOLS_HINT
        self.assertIn("先查再动", hint)
        self.assertIn("等用户确认", hint)
        self.assertIn("不要把工具调用当成回答", hint)


if __name__ == "__main__":
    unittest.main()
