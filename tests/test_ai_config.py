#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""AI 接入配置（2026-12-06）。

## 为什么必须测

设置页要存用户 API key。三个不能出错的点：

1. **密钥不能明文外泄** —— `describe()` / `redact()` 必须只回尾 4 位
2. **前端不能直连 LLM** —— CSP 是 `connect-src 'none'`，调用必须走后端
3. **配置要有默认值兜底** —— 用户只填 key 不填 base_url 时不能拼出非法 URL
"""

from __future__ import annotations

import os
import re
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "core"))


class RedactTest(unittest.TestCase):
    def setUp(self):
        import ai_config
        self.m = ai_config

    def test_key_only_tail_visible(self):
        # 用明显是占位符的形态（避免被密钥自检误判为真实凭据）。
        out = self.m.redact({"api_key": "FAKE-KEY-FOR-TEST-ONLY-tail"})
        self.assertTrue(out["api_key"].endswith("tail"))
        self.assertNotIn("FAKE-KEY-FOR-TEST", out["api_key"])
        self.assertTrue(out["api_key"].startswith("*"))

    def test_empty_key_not_marked_set(self):
        out = self.m.redact({"api_key": ""})
        self.assertFalse(out["api_key_set"])
        self.assertEqual(out["api_key"], "")

    def test_short_key_fully_masked_or_tail(self):
        """短 key 也不能整段泄漏（尾 4 位规则恒成立）。"""
        out = self.m.redact({"api_key": "ab"})
        self.assertNotEqual(out["api_key"], "ab")


class SaveConfigTest(unittest.TestCase):
    def setUp(self):
        import ai_config
        self.m = ai_config
        self.tmp = tempfile.TemporaryDirectory()
        self._orig = self.m.CONFIG_RELPATH
        # 重定向到临时目录
        self.m.CONFIG_RELPATH = (os.path.basename(self.tmp.name), "ai_config.json")
        self.m._config_path = lambda: Path(self.tmp.name) / "ai_config.json"

    def tearDown(self):
        self.m.CONFIG_RELPATH = self._orig
        self.tmp.cleanup()

    def test_defaults_filled(self):
        """只给 key 时 base_url / model 要回落默认值。"""
        self.m.save_config({"api_key": "FAKE-KEY-FOR-TEST-ONLY"})
        cfg = self.m.load_config()
        self.assertEqual(cfg["base_url"], self.m.DEFAULT_BASE_URL)
        self.assertEqual(cfg["model"], self.m.DEFAULT_MODEL)

    def test_unknown_keys_rejected(self):
        """白名单之外的字段不得进配置文件。"""
        self.m.save_config({"api_key": "sk-x", "evil": "rm -rf /"})
        cfg = self.m.load_config()
        self.assertNotIn("evil", cfg)

    def test_file_mode_0600(self):
        """密钥文件必须 0600。"""
        self.m.save_config({"api_key": "FAKE-KEY-FOR-TEST-ONLY"})
        mode = oct(os.stat(Path(self.tmp.name) / "ai_config.json").st_mode)[-3:]
        self.assertEqual(mode, "600")

    def test_not_ready_without_key(self):
        self.m.save_config({"enabled": True})
        self.assertFalse(self.m.is_ready())

    def test_ready_when_complete(self):
        self.m.save_config({"enabled": True, "api_key": "FAKE-KEY-FOR-TEST-ONLY", "model": "m"})
        self.assertTrue(self.m.is_ready())


class SecurityTest(unittest.TestCase):
    """两个架构级约束。"""

    def test_csp_blocks_direct_llm(self):
        """CSP 必须是 connect-src 'none' —— 前端不容许直连 LLM。

        这不是懒，是设计：密钥只在后端，前端连它都看不到。
        """
        conf = (ROOT / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8")
        self.assertIn("connect-src 'none'", conf)

    def test_ai_flags_whitelisted_in_rust(self):
        """新增的 --ai-* 必须进 Rust 白名单，否则前端调不动。"""
        rs = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
        for flag in ("--ai-status", "--ai-set", "--ai-base-url", "--ai-api-key",
                     "--ai-model", "--ai-enable", "--ai-disable", "--ai-test",
                     "--ai-advise", "--ai-organize", "--ai-inventory"):
            with self.subTest(flag=flag):
                self.assertIn(f'"{flag}"', rs)

    def test_no_password_text_input(self):
        """密码框必须 type=password，不得退化成 text。

        曾发生过一次全局替换把 13 处 `type="password"` 污染成占位符，
        导致所有密钥框都变明文 —— 这个测试防再犯。
        """
        html = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        self.assertIn('type="password"', html)
        # 不得出现模板占位符残留
        self.assertNotIn("{{PASSWORD", html)


class AdvisorFallbackTest(unittest.TestCase):
    """AI 未配置时必须降级为规则版，而不是报错。"""

    def setUp(self):
        import ai_advisor
        self.m = ai_advisor

    def test_rule_findings_flag_oversized_domains(self):
        inv = {"domains": {"飞书/Lark": 99}, "skills": [], "skill_count": 99}
        findings = self.m._rule_findings(inv)
        self.assertTrue(any("飞书" in str(f.get("skills")) for f in findings))

    def test_rule_recommendations_flag_missing_office(self):
        inv = {"domains": {"设计/UI": 5}, "skills": [{"name": "design"}],
               "skill_count": 1}
        recs = self.m._rule_recommendations(inv, [])
        self.assertTrue(any("office" in r["package"].lower()
                            or "xlsx" in r["package"].lower() for r in recs))

    def test_no_recommendation_when_office_present(self):
        inv = {"domains": {}, "skill_count": 1,
               "skills": [{"name": "office-xlsx"}]}
        recs = self.m._rule_recommendations(inv, [])
        self.assertFalse(any("xlsx" in r["package"].lower() for r in recs))

    def test_parse_json_tolerates_fences(self):
        got = self.m._parse_json('```json\n{"a":1}\n```')
        self.assertEqual(got, {"a": 1})

    def test_parse_json_tolerates_prose(self):
        got = self.m._parse_json('好的，结果如下：\n{"a": 2}\n以上。')
        self.assertEqual(got, {"a": 2})

    def test_parse_json_returns_none_on_garbage(self):
        self.assertIsNone(self.m._parse_json("完全不是 JSON"))


if __name__ == "__main__":
    unittest.main()


class AutoEnableTest(unittest.TestCase):
    """填了 key 就自动启用（2026-12-06 用户实测卡住）。

    ## 实际故障

    用户填了 base_url + api_key + model，但界面仍显示「未就绪」，
    测试连接报「配置不完整（需要 api_key + model + 启用）」。
    根因：`enabled` 仍是 False —— 保存时没有「填了 key 就该启用」的语义，
    用户还得再点一次「启用」按钮，但他不知道这一步。

    ## 修法

    `save_config` 里：`if clean.get("api_key"): clean["enabled"] = True`
    """

    def setUp(self):
        import ai_config
        self.m = ai_config
        self.tmp = tempfile.TemporaryDirectory()
        self._orig = self.m.CONFIG_RELPATH
        self.m._config_path = lambda: Path(self.tmp.name) / "ai_config.json"

    def tearDown(self):
        self.m.CONFIG_RELPATH = self._orig
        self.tmp.cleanup()

    def test_key_implies_enabled(self):
        self.m.save_config({"api_key": "FAKE-KEY-FOR-TEST-ONLY"})
        self.assertTrue(self.m.load_config()["enabled"])

    def test_explicit_disable_wins(self):
        """显式停用时不得被「填了 key」覆盖。"""
        self.m.save_config({"api_key": "FAKE-KEY-FOR-TEST-ONLY", "enabled": False})
        self.assertFalse(self.m.load_config()["enabled"])


class ListModelsTest(unittest.TestCase):
    """`/models` 拉取（用户要求「可以通过点击自动获取」）。"""

    def test_no_key_returns_reason_not_crash(self):
        import ai_config
        orig = ai_config.load_config
        ai_config.load_config = lambda: {"api_key": "", "base_url": "http://x"}
        try:
            r = ai_config.list_models()
            self.assertFalse(r["ok"])
            self.assertIn("API Key", r["reason"])
            self.assertEqual(r["models"], [])
        finally:
            ai_config.load_config = orig

    def test_cli_flag_registered(self):
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        self.assertIn('"--ai-models"', parser)
        rs = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
        self.assertIn('"--ai-models"', rs)


class ReasoningModelBudgetTest(unittest.TestCase):
    """推理模型的 token 预算（2026-12-06 实测）。

    ## 实测事实

    端点 `api.example.com` 上的 `deepseek-v4.1-flash-1017` 是推理模型：

    | max_tokens | reasoning | 正文 |
    |---|---|---|
    | 4096（原默认）| 4096 | **0（空文本）** |
    | 8000 | 4830 | 6288 字符 |

    `max_tokens` 是 **reasoning + 正文的总和**。4096 会被思考吃光，
    表现为「AI 返回空文本」，极易误判成配置错误。

    ## 因此

    默认必须是 8192，且提示词要明确「直接给结论，不要长篇推理」。
    """

    def test_default_max_tokens_is_8192(self):
        src = (ROOT / "core" / "ai_config.py").read_text(encoding="utf-8")
        self.assertIn("clean.setdefault(\"max_tokens\", 8192)", src)

    def test_advisor_requests_full_budget(self):
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        self.assertGreaterEqual(src.count("max_tokens=8192"), 2,
                                "advise / organize 都要显式给足预算")

    def test_system_prompt_asks_for_brevity(self):
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        self.assertIn("不要长篇推理", src)


class EmptyReplyNotFailureTest(unittest.TestCase):
    """推理模型输出空 content 时不能判测试失败。"""

    def test_empty_text_with_reasoning_is_ok(self):
        src = (ROOT / "core" / "ai_config.py").read_text(encoding="utf-8")
        # test_connection 必须处理「有 usage 但 content 为空」
        self.assertIn("reasoning_tokens", src)
        self.assertIn("模型已响应，但输出为空", src)


class AdvisorPageTest(unittest.TestCase):
    """AI 顾问页（2026-12-06）：推荐与整理的前端入口。

    ## 为什么合成一页
    两个功能的输入完全相同（本机技能/MCP/插件清单），只是问题不同。
    拆成两页会让用户在两个几乎一样的页面之间来回切换。

    ## 为什么进页不自动跑 AI
    一次调用 30-60 秒且花钱。切页就扣费不可接受 —— 用户点「读取现状」
    看清 AI 能看到什么，再决定要不要分析。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_nav_entry_registered(self):
        """导航项与 PAGES 映射必须同时存在。

        （我实际踩过：只写了 section 没写导航项，页面根本进不去 ——
          因为脚本在第三处断言失败时中断，前两处的写入没落盘。）
        """
        self.assertIn('data-page="advisor"', self.HTML)
        self.assertIn('advisor: "page-advisor"', self.HTML)
        self.assertIn('id="page-advisor"', self.HTML)

    def test_three_states_implemented(self):
        """空态 / 加载态 / 结果态三者都要有。"""
        for cls in ("adv-empty", "adv-loading", "adv-card"):
            with self.subTest(cls=cls):
                self.assertIn(cls, self.HTML)

    def test_no_auto_run_on_page_switch(self):
        """切到顾问页只渲染壳，不得自动调 AI。"""
        import re
        m = re.search(r'if \(page === "advisor"\)(.{0,60})', self.HTML)
        self.assertIsNotNone(m)
        body = m.group(1)
        self.assertIn("renderAdvisor", body)
        self.assertNotIn("advisorRun", body, "切页不得触发 AI 调用")

    def test_rules_mode_is_labelled(self):
        """规则版必须标出来 —— 否则用户会以为是 AI 结论。"""
        self.assertIn("adv.rules", self.HTML)
        self.assertIn('d.source === "ai"', self.HTML)

    def test_loading_shows_elapsed_seconds(self):
        """加载态要显示已用秒数（只转圈会让用户以为卡死）。"""
        self.assertIn("adv-elapsed", self.HTML)
        self.assertIn("ADVISOR_TIMER", self.HTML)
        # 计时器必须被清掉，否则切页后还在跑
        self.assertIn("clearInterval(ADVISOR_TIMER)", self.HTML)

    def test_raw_text_fallback_rendered(self):
        """AI 返回非 JSON 时原文要展示，不丢结果。"""
        self.assertIn("adv-raw", self.HTML)
        self.assertIn("d.text", self.HTML)


class DryRunRegressTest(unittest.TestCase):
    """`--market-install --dry-run` 曾经**真的执行安装**（2026-12-06 实测踩到）。

    ## 事故经过

    我用 `--market-install anthropics/skills@xlsx --yes --dry-run` 想先看看
    会跑什么命令，结果它**真装上了**（技能目录 160 → 161，lock 41 → 42 条，
    skill catalog 里立刻出现 `xlsx`）。

    ## 根因

    安装出口只检查了 `--yes`，**完全不认 `--dry-run`**：

    ```python
    if not getattr(args, "yes", False):
        ...return 2
    result = execute_plan(plan)      # ← dry-run 也走到这里
    ```

    其它写命令（backup / export / delete）都正确传了 `dry_run=`，只有安装漏了。

    ## 修法

    `--dry-run` 判定**排在 `--yes` 之前**，只打印计划、返回 0、绝不执行。
    """

    def test_dry_run_checked_before_yes(self):
        src = (ROOT / "core" / "cli_handlers_market.py").read_text(encoding="utf-8")
        # 先定位安装出口函数，再在函数体内比顺序 —— 全局 index 会撞上别的
        # 命令里的 dry_run/yеs 判定（backup / export 也各有自己的）。
        start = src.index("def _run_market_write")
        body = src[start:start + 4000]
        dry = body.index('getattr(args, "dry_run", False)')
        yes = body.index('getattr(args, "yes", False)')
        self.assertLess(dry, yes, "dry-run 分支必须在 yes 分支之前")

    def test_dry_run_returns_zero_and_never_executes(self):
        src = (ROOT / "core" / "cli_handlers_market.py").read_text(encoding="utf-8")
        i = src.index('getattr(args, "dry_run", False)')
        seg = src[i:i + 900]
        self.assertIn("return 0", seg, "dry-run 应返回 0（表示成功预览）")
        self.assertNotIn("execute_plan", seg, "dry-run 分支不得调用 execute_plan")


class AdvisorActionTest(unittest.TestCase):
    """顾问页结果必须有可执行操作（用户要求「不能只展示」）。"""

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_install_button_only_for_real_packages(self):
        """只有 `owner/repo@skill` 形态才给安装按钮。

        `（无需新增）` 这类占位不是包名 —— 给它按钮会让人以为点一下就能「不装东西」。
        """
        self.assertIn("adv-install", self.HTML)
        self.assertIn("installable", self.HTML)

    def test_install_does_dry_run_first(self):
        """安装前必须 dry-run 拿真实 argv 给用户看。"""
        i = self.HTML.index("async function advisorInstall")
        seg = self.HTML[i:i + 2000]
        self.assertIn("--dry-run", seg)
        self.assertIn("confirmModal", seg, "必须确认才执行")

    def test_outdated_gets_upgrade_others_locate(self):
        """过时给升级，冗余只给定位（代删不可恢复）。"""
        self.assertIn('a === "adv-upgrade"', self.HTML)
        self.assertIn('a === "adv-locate"', self.HTML)
        # 定位只跳页 + 填搜索框，不得调用删除
        i = self.HTML.index("function advisorLocate")
        seg = self.HTML[i:i + 900]
        self.assertIn("switchPage", seg)
        self.assertNotIn("delete", seg.lower(), "定位不得代删")

    def test_refresh_after_install(self):
        """装完要刷新现状，否则概览技能数还是旧的。"""
        i = self.HTML.index("async function advisorInstall")
        seg = self.HTML[i:i + 3000]
        self.assertIn("advisorLoadInventory", seg)


class AdvisorChatTest(unittest.TestCase):
    """对话约束（2026-12-06 用户要求）。

    > 需要提供对话的方式，并根据对话反馈的内容重新更新相关建议。

    ## 为什么不能只把原话塞进提示词

    用户说「我不做 PPT」如果只存成一句历史，下次分析时模型未必会重新读它，
    而且历史越长越容易被截断。所以先把反馈**抽成结构化偏好**
    （exclude / include），之后每次分析都作为强约束注入。

    ## 实测效果

    ```
    $ --ai-feedback "我不做 PPT，飞书那套也不用"
      source=ai  exclude=['PPT', '飞书']

    $ --ai-advise          （同一台机器，带偏好）
      summary: ...MCP 与 DSH 插件无需新增。
      [high] anthropics/skills@xlsx
      [high] anthropics/skills@docx
      → pptx 已消失，飞书不再推荐新增
    ```
    """

    def setUp(self):
        import ai_prefs
        import ai_advisor
        self.prefs = ai_prefs
        self.advisor = ai_advisor
        self.tmp = tempfile.TemporaryDirectory()
        self._orig = self.prefs._prefs_path
        self.prefs._prefs_path = lambda: Path(self.tmp.name) / "ai_prefs.json"

    def tearDown(self):
        self.prefs._prefs_path = self._orig
        self.tmp.cleanup()

    def test_constraint_block_empty_when_no_prefs(self):
        self.assertEqual(self.prefs.constraint_block(), "")

    def test_constraint_block_renders_exclude(self):
        self.prefs.set_constraints(["PPT", "飞书"], [])
        block = self.prefs.constraint_block()
        self.assertIn("PPT", block)
        self.assertIn("飞书", block)
        self.assertIn("不得", block, "必须写明是硬约束")

    def test_exclude_accumulates_include_replaces(self):
        """否决是累加的（很少反复），需求是覆盖的（会变）。"""
        self.prefs.set_constraints(["PPT"], [])
        self.prefs.set_constraints(["飞书"], [])
        self.assertEqual(sorted(self.prefs.load()["exclude"]), ["PPT", "飞书"])

        self.prefs.set_constraints([], ["xlsx"])
        self.prefs.set_constraints([], ["docx"])
        self.assertEqual(self.prefs.load()["include"], ["docx"])

    def test_history_capped(self):
        """对话历史上限，防止无限增长。"""
        for i in range(60):
            self.prefs.add_turn("user", f"m{i}")
        self.assertLessEqual(len(self.prefs.load()["history"]), self.prefs.MAX_HISTORY)

    def test_parse_feedback_degrades_without_ai(self):
        """AI 未配置时不解析结构，但原话要留住（不静默丢）。"""
        import ai_config
        orig = ai_config.is_ready
        ai_config.is_ready = lambda: False
        try:
            r = self.advisor.parse_feedback("我不做 PPT")
            self.assertTrue(r["ok"])
            self.assertEqual(r["source"], "rules")
            self.assertEqual(r["notes"], "我不做 PPT")
        finally:
            ai_config.is_ready = orig

    def test_empty_feedback_rejected(self):
        r = self.advisor.parse_feedback("   ")
        self.assertFalse(r["ok"])

    def test_prompts_include_constraints(self):
        """advise / organize 的提示词都必须带约束块。"""
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        self.assertGreaterEqual(src.count("constraint_block"), 2,
                                "advise 与 organize 都要注入偏好")

    def test_prompts_cover_three_categories(self):
        """建议要涵盖 MCP / skill / DSH 三类（用户明确要求）。"""
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        for kw in ("MCP 端点", "DSH 插件", "技能"):
            with self.subTest(kw=kw):
                self.assertIn(kw, src)


class AdvisorNavOrderTest(unittest.TestCase):
    """「AI 建议的 Tab 应该放到最下面，不应该插在 MCP 和 DSH 插件之间」。"""

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_advisor_after_dsh(self):
        lines = self.HTML.split("\n")
        dsh = next(i for i, line in enumerate(lines) if 'id="nav-dsh"' in line)
        adv = next(i for i, line in enumerate(lines) if 'data-page="advisor"' in line)
        mcp = next(i for i, line in enumerate(lines) if 'data-page="mcp"' in line)
        self.assertLess(mcp, dsh)
        self.assertLess(dsh, adv, "AI 顾问必须在 DSH 插件之后（不在 MCP 与 DSH 之间）")


class AdvisorChatUiTest(unittest.TestCase):
    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def _fn_body(self, name: str) -> str:
        """取一个顶层函数的完整函数体。

        ## 为什么用正则找「下一个顶层函数」而不是固定字符窗口
        固定窗口随实现长度变化 —— 实测改过两次就要跟着改窗口。
        用「下一个 `  function`」作边界，函数怎么改都不会失效。
        """
        i = self.HTML.index(f"function {name}(")
        m = re.search(r"\n  (?:async )?function [A-Za-z_]", self.HTML[i + 10:])
        end = i + 10 + m.start() if m else len(self.HTML)
        return self.HTML[i:end]

    def test_chat_panel_rendered(self):
        for cls in ("adv-chat", "adv-chips", "adv-thread", "adv-composer"):
            with self.subTest(cls=cls):
                self.assertIn(cls, self.HTML)

    def test_constraints_visible_as_chips(self):
        """已记录的约束必须可见 —— 否则用户会怀疑建议为什么没提某样东西。"""
        i = self.HTML.index("function chatPanel")
        seg = self.HTML[i:i + 900]
        self.assertIn("adv-chip", seg)
        self.assertIn("prefs.exclude", seg)

    def test_feedback_auto_reruns_analysis(self):
        """反馈落库后要自动重跑上次的分析，否则界面还是旧建议。"""
        seg = self._fn_body("advisorSendFeedback")
        self.assertIn("advisorRun", seg, "必须重新分析")
        self.assertIn("ADVISOR_RUN", seg, "要记住上次跑的是哪种分析")

    def test_enter_key_submits(self):
        self.assertIn("key === \"Enter\"", self.HTML)


class PromptFStringTest(unittest.TestCase):
    """提示词不得用 f-string 包 JSON 示例（2026-12-06 实测崩溃）。

    ## 事故

    `organize` 的提示词写成 f-string，正文里却带着 JSON 示例。
    f-string 把那段 JSON 当成格式化表达式，抛：

    ValueError: Invalid format specifier '"redundant|outdated|overlap",...'

    后果：AI 与规则版**两条路都崩**，前端只拿到空对象 ——
    用户看到的是一张只有标题「整理 规则版」的空白卡片。

    ## 为什么 advise 当时没事

    它的花括号恰好是合法表达式，**纯属运气**。
    这类 bug 不在语法检查时暴露，只在运行时炸，必须靠结构检查守。

    ## 判据

    `ai_advisor.py` 里任何 f-string 都不得含 JSON 起始序列（花括号加引号）。
    """

    def test_no_json_braces_in_fstrings(self):
        """f-string 里不得出现**JSON 字面量**。

        ## 判据要精确，否则误报

        `{", ".join(...)}` 这种合法表达式也以 `{"` 开头，但它是金表达式
        不是 JSON。真正的危险形态是 JSON 的键值对：

            {"summary":"...","findings":[...]}

        特征是「花括号 + 引号 + 标识符 + 引号 + 冒号」。
        """
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        # JSON 对象字面量：{"key": （中间可能有空格）
        # 必须排除 `{{"..."` 这种**转义过的**写法 —— 那是 f-string 里
        # 正确展示 JSON 的方式（`{{` 渲染成 `{`），不会抛异常。
        json_literal = re.compile(r'(?<!\{)\{\s*"[A-Za-z_][A-Za-z0-9_]*"\s*:')
        bad = []
        for m in re.finditer(r'f"""(.*?)"""', src, re.S):
            if json_literal.search(m.group(1)):
                line = src[:m.start()].count("\n") + 1
                bad.append((line, json_literal.search(m.group(1)).group(0)))
        if bad:
            for line, snippet in bad:
                self.fail(
                    f"L{line} 的 f-string 含 JSON 字面量 {snippet!r}，运行时会抛 "
                    f"ValueError: Invalid format specifier。改用普通字符串 + 拼接。")

    def test_inventory_prompt_covers_three(self):
        """提示词构造要能真正跑通，且三类都在。"""
        import ai_advisor
        inv = {"skills": [], "skill_count": 0, "domains": {},
               "mcp_endpoints": [], "dsh_plugins": [], "dsh_profile_count": 0,
               "clients": [], "outdated": [], "unknown_source": 0}
        prompt = ai_advisor._inventory_prompt(inv)
        self.assertIsInstance(prompt, str)
        self.assertIn("MCP 端点", prompt)
        self.assertIn("DSH 插件", prompt)


class AdvisorFixedChatTest(unittest.TestCase):
    """对话区必须固定在底部（2026-12-06 用户要求）。

    > 对话的部分应该固定显示在最下面，不应该受上面展示内容的影响。

    ## 为什么不用 position: sticky

    sticky 在「内容比视口短」时会跟着内容走 —— 滚到顶部就看不见了。
    这里要的是**永远在底部**：flex 列 + 内容区 flex:1 + overflow，
    对话区自然压在底部且不随内容滚动。

    ## 为什么渲染函数要拆开

    内容会反复重渲染（读取现状 / 分析 / 反馈），但对话区必须稳定存在。
    如果共用一个 innerHTML 赋值，每次重绘都会把用户正在输入的框冲掉。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_shell_layout_exists(self):
        for cls in ("adv-shell", "adv-scroll"):
            with self.subTest(cls=cls):
                self.assertIn(cls, self.HTML)

    def test_chat_is_separate_container(self):
        """对话容器与内容容器是**兄弟**，不是父子。

        判据看标签而不是字节距离：`<div id="advisor-body" ...></div>` 必须
        先闭合，`advisor-chat` 才出现。
        """
        self.assertIn('id="advisor-chat"', self.HTML)
        i = self.HTML.index('id="advisor-body"')
        seg = self.HTML[i:i + 600]
        # advisor-body 是自闭合空 div（`...></div>`），在 advisor-chat 之前关闭
        body_close = seg.index("</div>")
        chat_at = seg.index("advisor-chat")
        self.assertLess(body_close, chat_at,
                        "advisor-chat 必须在 advisor-body 闭合之后（兄弟关系）")

    def test_chat_render_is_standalone(self):
        self.assertIn("function renderAdvisorChat", self.HTML)

    def test_typing_not_clobbered(self):
        """正在输入时不重建对话区（否则已输入的文字被清空）。"""
        i = self.HTML.index("function renderAdvisorChat")
        seg = self.HTML[i:i + 900]
        self.assertIn("adv-feedback", seg)
        self.assertIn("return", seg)

    def test_scroll_area_overflow(self):
        """内容区必须自己滚，否则整页跟着滚、对话区就跑了。"""
        self.assertIn(".adv-scroll { flex: 1 1 auto; min-height: 0; overflow-y: auto;",
                      self.HTML)

    def test_chat_pinned_to_bottom(self):
        """对话区必须贴底（margin-top: auto），不是浮在内容下面。

        `margin-top: auto` 在 flex 列里把元素推到末端 ——
        内容少时贴底、内容多时仍在底部（内容区自己滚）。
        """
        self.assertIn("#advisor-chat { flex: 0 0 auto; margin-top: auto; }",
                      self.HTML)

    def test_shell_height_is_capped(self):
        """shell 高度必须**限定上限**，否则对话区被推出视口。

        实测教训：用 `min-height: calc(100vh - ...)` 时，main 的 padding
        与页头高度叠加后总高超出视口 —— 对话区只露出顶部一条。
        必须用 `max-height`。
        """
        i = self.HTML.index(".adv-shell {")
        seg = self.HTML[i:i + 400]
        self.assertIn("max-height", seg)
        self.assertNotIn("min-height: calc(100vh", seg,
                         "min-height 会超出视口，必须用 max-height")

    def test_chat_in_empty_state(self):
        """空态也要有对话入口。"""
        i = self.HTML.index("async function renderAdvisor") if "async function renderAdvisor" in self.HTML else self.HTML.index("function renderAdvisor")
        seg = self.HTML[i:i + 2600]
        self.assertIn("renderAdvisorChat", seg)


class ChatInterfaceTest(unittest.TestCase):
    """对话要像主流 Agent（2026-12-06 用户要求）。

    > 对话部分应该做得和所有大模型 Agent 一样。

    ## 对齐的六个要素

    | 要素 | 实现 |
    |---|---|
    | 气泡对话 | 用户右 / AI 左，各有角色标识 |
    | **真实 AI 回复** | 不是只抽约束，AI 要说话（还可追问） |
    | 多行输入 | Enter 发送、Shift+Enter 换行、随内容长高 |
    | 自动滚到底 | 新消息后滚到末尾 |
    | 打字中状态 | 三个点动画（反馈类，不是装饰） |
    | 清空对话 | 一键开始新对话 |

    ## 关键：AI 回复与偏好抽取必须在**同一次调用**里

    分开两次会有不一致风险：回复说「好的，不做 PPT」但 exclude 里没有。
    实测一次调用可同时产出 reply + exclude（还会自动扩展同义词：
    PPT → PPT/演示文稿/幻灯片）。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def _fn_body(self, name: str) -> str:
        """取一个顶层函数的完整函数体。

        ## 为什么用正则找「下一个顶层函数」而不是固定字符窗口
        固定窗口随实现长度变化 —— 实测改过两次就要跟着改窗口。
        用「下一个 `  function`」作边界，函数怎么改都不会失效。
        """
        i = self.HTML.index(f"function {name}(")
        m = re.search(r"\n  (?:async )?function [A-Za-z_]", self.HTML[i + 10:])
        end = i + 10 + m.start() if m else len(self.HTML)
        return self.HTML[i:end]

    def test_bubble_roles(self):
        for cls in ("adv-msg", "adv-bubble", "adv-msg.me", "adv-msg.ai"):
            with self.subTest(cls=cls):
                self.assertIn(cls, self.HTML)

    def test_textarea_not_input(self):
        """多行输入必须是 textarea。"""
        i = self.HTML.index('id="adv-feedback"')
        seg = self.HTML[max(0, i - 200):i + 200]
        self.assertIn("textarea", seg.lower())
        self.assertNotIn('type="text"', seg)

    def test_enter_sends_shift_newline(self):
        i = self.HTML.index("function bindAdvisorChat")
        seg = self.HTML[i:i + 1400]
        self.assertIn("e.shiftKey", seg)
        self.assertIn("Enter", seg)

    def test_ime_composition_guarded(self):
        """中文输入法组词时按 Enter 不能发出去（否则发半成品拼音）。"""
        i = self.HTML.index("function bindAdvisorChat")
        seg = self.HTML[i:i + 1400]
        self.assertIn("isComposing", seg)

    def test_autoscroll_and_typing(self):
        self.assertIn("scrollChatToEnd", self.HTML)
        self.assertIn("adv-thinking", self.HTML)
        self.assertIn("adv-dots", self.HTML)

    def test_reduced_motion_respected(self):
        """三点动画必须尊重减少动态偏好。

        本项目用**统一的** `@media (prefers-reduced-motion: reduce)` 块
        兜底所有动画（通配 + 具体补偿），不在每个组件里写局部块 ——
        局部块容易漏，且分散难审。
        """
        i = self.HTML.index("@media (prefers-reduced-motion: reduce)")
        seg = self.HTML[i:i + 2000]
        self.assertIn(".adv-dots span", seg)

    def test_clear_exists(self):
        self.assertIn('a === "adv-clear"', self.HTML)
        self.assertIn("advisorClearChat", self.HTML)

    def test_hints_only_when_empty(self):
        """建议胶囊只在空历史时出现 —— 有历史还显示像没在听。"""
        # 用「下一个顶层函数」作边界（固定窗口会随实现变长而失效）
        i = self.HTML.index("function chatPanel")
        m = re.search(r"\n  (?:async )?function [A-Za-z_]", self.HTML[i + 10:])
        end = i + 10 + m.start() if m else len(self.HTML)
        seg = self.HTML[i:end]
        self.assertIn('hist.length ? ""', seg)

    def test_failure_restores_input(self):
        """发送失败要把用户输入还原，不能丢。"""
        # 用「下一个顶层函数」作为边界，而不是固定字符窗口 ——
        # 窗口随实现长度变化，写死必然过时（实测改过两次）。
        seg = self._fn_body("advisorSendFeedback")
        self.assertIn("inp.value = text", seg)

    def test_ai_reply_and_prefs_single_call(self):
        """后端必须一次调用同时给 reply 与 exclude。"""
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        funct = src[src.index("def _chat_with_user"):src.index("def parse_feedback")]
        self.assertIn('"reply"', funct)
        self.assertIn('"exclude"', funct)
        self.assertEqual(funct.count("chat("), 1, "只允许一次 LLM 调用")

    def test_history_has_timestamps(self):
        src = (ROOT / "core" / "ai_prefs.py").read_text(encoding="utf-8")
        self.assertIn('"at"', src)


class AgentChatFormTest(unittest.TestCase):
    """会话要对齐 DeepSeek Harness 自身形态（2026-12-06 用户要求）。

    > 会话需要参照目前你自身的这种形式，内容中也需要有信息流的展示，
    > 思考过程也需要

    ## 对齐的五个特征

    | 特征 | 实现 |
    |---|---|
    | 消息工具条 | 复制 / 赞 / 踩 / 用量 tok / 时间（在气泡**下方**）|
    | 思考过程块 | 可折叠 `<details>`，显示 reasoning 字符数 |
    | 信息流 | 等待期间逐步展示「收到 → 附上下文 → 等待模型」|
    | 大圆角输入区 | 输入在上、提示与模型名在下 |
    | 圆形实心发送 | `--r-pill` + 强调底色 |

    ## 关键：reasoning 必须真的从端点拿

    实测该端点返回 `message.reasoning_content`（289 字符），
    此前代码只取 `content`，**思考过程被整个丢掉**。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_reasoning_captured_backend(self):
        """后端必须解析 reasoning_content 并返回。"""
        src = (ROOT / "core" / "ai_config.py").read_text(encoding="utf-8")
        self.assertIn("reasoning_content", src)
        self.assertIn('"reasoning"', src)

    def test_tokens_captured(self):
        src = (ROOT / "core" / "ai_config.py").read_text(encoding="utf-8")
        self.assertIn('"tokens"', src)
        self.assertIn("reasoning_tokens", src)

    def test_reasoning_persisted(self):
        """思考过程要随消息落库 —— 否则刷新后消失。"""
        src = (ROOT / "core" / "ai_prefs.py").read_text(encoding="utf-8")
        self.assertIn('entry["reasoning"]', src)
        self.assertIn('entry["tokens"]', src)

    def test_message_tools_present(self):
        for cls in ("adv-msg-tools", "adv-tool-b", "adv-tool-t"):
            with self.subTest(cls=cls):
                self.assertIn(cls, self.HTML)
        for act in ("adv-copy", "adv-feedback-vote"):
            with self.subTest(act=act):
                self.assertIn(act, self.HTML)

    def test_think_block_collapsible(self):
        """思考块用 details —— 默认折叠但入口可见。"""
        self.assertIn("adv-think", self.HTML)
        self.assertIn("<details", self.HTML)
        self.assertIn("adv-think-body", self.HTML)

    def test_step_stream(self):
        """信息流：等待期间显示步骤。"""
        self.assertIn("function advStep", self.HTML)
        self.assertIn("adv-steps", self.HTML)
        self.assertIn("adv-step-ic", self.HTML)

    def test_composer_box_layout(self):
        """大圆角输入区：输入在上、信息条在下。"""
        self.assertIn("adv-composer-box", self.HTML)
        self.assertIn("adv-composer-bar", self.HTML)
        self.assertIn("adv-composer-model", self.HTML)

    def test_send_button_is_round(self):
        """发送按钮必须圆形 + 强调底色（不得被旧规则覆盖）。

        实测踩过：同一条 `.adv-send` 有两条规则，旧的在后面把
        `border-radius: var(--r-pill)` 覆盖成 `--r-control`（8px）。
        """
        src = self.HTML
        # 只允许一条 .adv-send 基础规则
        n = src.count("  .adv-send {")
        self.assertEqual(n, 1, f".adv-send 基础规则应只有 1 条，实际 {n} 条")
        i = src.index("  .adv-send {")
        seg = src[i:i + 300]
        self.assertIn("var(--r-pill)", seg)
        self.assertIn("var(--accent)", seg)

    def test_token_format_helper(self):
        self.assertIn("function fmtTokens", self.HTML)

    def test_vote_cli_registered(self):
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        rs = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
        self.assertIn('"--ai-vote"', parser)
        self.assertIn('"--ai-vote"', rs)
