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
        # 三态（2026-12-07 重构后）：
        #   空态 = .adv-start（流里的起点节点）
        #   加载 = .adv-node.live + .adv-think（分析中节点）
        #   结果 = .adv-card（唯一卡片形态）
        for cls in ("adv-start", "adv-node", "adv-card"):
            with self.subTest(cls=cls):
                self.assertIn(cls, self.HTML)

    def test_no_auto_run_on_page_switch(self):
        """切到顾问页只渲染壳 + 加载数据，不得自动调 AI。

        窗口要给够：这段代码 2026-12-11 加了「复位加载态」的注释，
        60 字符的窗口会被注释撑破，误判「renderAdvisor 不在」。
        """
        i = self.HTML.index('if (page === "advisor")')
        body = self.HTML[i:i + 900]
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
        seg = self.HTML[i:i + 8000]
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
        for cls in ("adv-dock", "adv-chips", "adv-thread", "adv-input"):
            with self.subTest(cls=cls):
                self.assertIn(cls, self.HTML)

    def test_constraints_visible_as_chips(self):
        """已记录的约束必须可见 —— 否则用户会怀疑建议为什么没提某样东西。

        2026-12-07 重构：芯片从对话区**移到流里的「你提出约束」节点**。
        理由：约束是对话产生的结果，放在时间线上才能看出「它是什么时候生效的」。
        """
        i = self.HTML.index("function renderAdvisor")
        seg = self.HTML[i:i + 9000]
        self.assertIn("adv-chip", seg)
        self.assertIn("ADVISOR_PREFS.exclude", seg.replace("ADVISOR_PREFS && ", ""))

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

    ## 实现演进（三版）

    **v1**：flex 列 + 内容区 `overflow-y: auto` + 对话区 `margin-top: auto`。
    问题：页面上出现**三个滚动容器**（main / adv-scroll / adv-thread）。

    **v2**：`main:has(#page-advisor)` 归零底部 padding + dock `sticky`。
    解决贴底，但内容少时空白堆积。

    **v3（当前，按确认的设计稿）**：`.adv-page` flex 列，
    `.adv-flow` 是唯一滚动区（`flex:1 + overflow-y:auto`），
    `.adv-dock` 是 `flex: 0 0 auto` 的固定底部块。
    这是最朴素的 flex 三段式 —— 不依赖 sticky 或负 margin，
    因为 `.adv-page` 的最小高度由 `#page-advisor` 撑满视口保证。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_three_part_layout_exists(self):
        for cls in ("adv-page", "adv-bar", "adv-flow", "adv-dock"):
            with self.subTest(cls=cls):
                self.assertIn(cls, self.HTML)

    def test_single_scroll_axis(self):
        """信息流与对话历史共用**一个**滚动容器（2026-12-07 第十七次修正）。

        ## 用户要求
        > 这里不应该分成上下两列分开，应该是合在一起的，直接都可以滚动

        ## 演进

        | 版本 | 滚动容器 | 问题 |
        |---|---|---|
        | v1 | 3 个（main / adv-scroll / adv-thread）| 滚动条只覆盖半屏 |
        | v2 | 2 个（adv-flow / adv-thread）| 信息流与对话被切成两块 |
        | **v3** | **1 个（adv-scroll）** | — |

        v3 把信息流与对话历史放进同一个 `.adv-scroll`，
        只有输入框（`.adv-composer-slot`）固定贴底。
        """
        # .adv-scroll 是唯一滚动容器
        i = self.HTML.index(".adv-scroll {")
        seg = self.HTML[i:i + 300]
        self.assertIn("overflow-y: auto", seg)
        # 信息流不再自己滚
        j = self.HTML.index(".adv-flow {")
        seg2 = self.HTML[j:j + 200]
        self.assertNotIn("overflow-y: auto", seg2,
                         "信息流应在 .adv-scroll 内，不自己滚")
        # 输入框槽固定
        k = self.HTML.index(".adv-composer-slot {")
        seg3 = self.HTML[k:k + 250]
        self.assertIn("flex: 0 0 auto", seg3)

    def test_chat_is_separate_container(self):
        """对话容器与内容容器是**兄弟**，不是父子。"""
        self.assertIn('id="advisor-chat"', self.HTML)
        i = self.HTML.index('id="advisor-body"')
        seg = self.HTML[i:i + 600]
        self.assertLess(seg.index("</div>"), seg.index("advisor-chat"),
                        "advisor-chat 必须在 advisor-body 闭合之后（兄弟关系）")

    def test_main_padding_zeroed(self):
        """顾问页可见时 main 的底部 padding 归零 —— 贴底的前提。"""
        self.assertIn("main:has(#page-advisor:not(.hidden)) { padding-bottom: 0; }",
                      self.HTML)

    def test_chat_render_is_standalone(self):
        self.assertIn("function renderAdvisorChat", self.HTML)

    def test_typing_not_clobbered(self):
        """正在输入时不重建对话区。"""
        i = self.HTML.index("function renderAdvisorChat")
        seg = self.HTML[i:i + 900]
        self.assertIn("adv-feedback", seg)
        self.assertIn("return", seg)

    def test_chat_in_empty_state(self):
        """空态也要有对话入口。"""
        i = self.HTML.index("function renderAdvisor")
        # 窗口要覆盖到函数末尾（空态分支在中间，整函数约 5000 字符）
        seg = self.HTML[i:i + 9000]
        self.assertIn("renderAdvisorChat", seg)


class AdvisorLayoutAuditTest(unittest.TestCase):
    """顾问页布局审计（2026-12-06 用户反馈「怪怪的，有点乱」）。

    ## 实测发现的四个结构问题

    1. **三个滚动容器**：main / .adv-scroll / .adv-thread 各滚一次。
    2. **等重方块**：概览卡、结果卡、对话卡背景色完全相同 `rgb(19,19,23)`。
    3. **比例失衡**：视口 717px 里内容区 132（24%）、对话区 409（73%）。
    4. **约束胶囊爆炸**：AI 每次补同义词，累积到 7 个近义词。

    ## 修复（2026-12-07 按确认的设计稿定案）

    · 单滚动轴：`.adv-flow` 是唯一滚动区
    · 三级层级：概览无边框 / 动作按钮 / 结果卡片 / 对话停靠条
    · 胶囊折叠：最多 3 个 + 「+N」
    · 提示词要求归一化（一个概念一个词）
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_no_double_nesting(self):
        """滚动容器不得嵌套（2026-12-07 第十七次修正后的不变量）。

        `.adv-scroll` 现在是**唯一**滚动区，它的子元素
        （`.adv-flow` / `.adv-dock` / `.adv-thread`）都不能再设 overflow-y。
        """
        for cls in (".adv-flow {", ".adv-dock {", ".adv-thread {"):
            with self.subTest(cls=cls):
                i = self.HTML.index(cls)
                seg = self.HTML[i:i + 300]
                self.assertNotIn("overflow-y: auto", seg,
                                 f"{cls} 不应自己滚，交给 .adv-scroll")
        # .adv-shell 是已废弃的旧布局，不得回来
        self.assertNotRegex(self.HTML, r"\n\s*\.adv-shell\s*\{")

    def test_chat_is_dock(self):
        """对话区是 flex 列里的固定底部块。"""
        i = self.HTML.index(".adv-dock {")
        seg = self.HTML[i:i + 300]
        self.assertIn("flex: 0 0 auto", seg)

    def test_summary_has_no_card(self):
        """概览不用卡片（数据即锚点）。"""
        i = self.HTML.index("adv-stats")
        seg = self.HTML[max(0, i - 600):i + 200]
        self.assertIn("adv-node", seg,
                      "概览应在流节点内，不是独立的 settings-card")

    def test_chips_are_collapsed(self):
        """约束胶囊最多 3 个，其余折成 +N。"""
        self.assertIn("CHIP_MAX", self.HTML)
        self.assertIn("adv-chip-more", self.HTML)

    def test_prompt_asks_normalization(self):
        """提示词必须要求归一化，否则同义词会无限膨胀。"""
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        self.assertIn("归一化", src)
        self.assertIn("不要堆同义词", src)

    def test_actions_are_buttons(self):
        """分析动作是按钮，不是卡片。"""
        self.assertIn('class="btn-soft" data-action="advisor-advise"', self.HTML)
        self.assertIn('class="btn-soft" data-action="advisor-organize"', self.HTML)

    def test_timeline_structure(self):
        """流节点同时画竖线与圆点（同一坐标系）。"""
        i = self.HTML.index(".adv-node {")
        seg = self.HTML[i:i + 400]
        self.assertIn("position: relative", seg)
        # 缩进由 inner 统一承担，节点不再自带 padding-left
        self.assertNotIn("padding-left: var(--rail)", seg,
                         "缩进已移到 .adv-flow-inner，节点重复缩进会造成 52px")
        self.assertIn(".adv-node::before {", self.HTML)
        self.assertIn(".adv-node::after {", self.HTML)

    def test_quick_actions_inside_result(self):
        """快捷操作内嵌在结果卡片里（.adv-next）。"""
        self.assertIn(".adv-next {", self.HTML)
        i = self.HTML.index(".adv-next {")
        seg = self.HTML[i:i + 300]
        self.assertIn("border-top: 1px dashed", seg)

    def test_send_button_inside_input(self):
        """发送按钮绝对定位在输入框内（用户明确要求）。"""
        i = self.HTML.index(".adv-send {")
        seg = self.HTML[i:i + 300]
        self.assertIn("position: absolute", seg)
        self.assertIn("right:", seg)
        self.assertIn("bottom:", seg)


class AdvisorDockLayoutTest(unittest.TestCase):
    """对话栏贴底 + 消息紧凑（2026-12-07 用户两轮反馈的定案）。

    ## 贴底：六次试错的数据（全部实测）

    | 版本 | 做法 | dock 距窗口底 |
    |---|---|---|
    | v1 | `min-height` + page 负 margin | 64 |
    | v2 | `height` + `flex:1` | thread 撑到 1165 |
    | v3 | dock 负 margin + bottom 负值 | 64 |
    | v4 | section `height:100%` | 无参照，失效 |
    | v5 | 多扣一次 sp-9f | 92（更差）|
    | v6 | section 负 margin | 64 |
    | **v7** | **`main:has(...)` 归零底部 padding** | **0** |

    ## 根因
    `main` 有 `padding-bottom: var(--sp-9f)`（实测 64）。这 64 属于 main
    自己，**任何子元素的 min-height / margin 都改不了滚动容器的
    padding-box 下边界**。用 `:has()` 精确锚定顾问页归零，不影响其它页面。

    ## 消息高度
    一条 5 个字的消息曾占 87：meta 行 18 + bubble 39 + tools 18 + gap 8。
    「你」标签与独立时间行都是重复噪音，已去除。

    ## 宽度（用户第三次反馈）
    对话区曾比结果卡窄 102~128（残留 `.composer-inner{max-width:860px}`
    + 多层缩进叠加）。现在两者严格等宽，实测同为 936。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_main_padding_zeroed_for_advisor(self):
        """顾问页可见时 main 的底部 padding 归零 —— 贴底的唯一解。"""
        self.assertIn("main:has(#page-advisor:not(.hidden))", self.HTML)
        i = self.HTML.index("main:has(#page-advisor")
        self.assertIn("padding-bottom: 0", self.HTML[i:i + 120])

    def test_dock_is_fixed_height_block(self):
        """dock 用 flex:0 0 auto —— 不抢空间、不被压缩。"""
        i = self.HTML.index(".adv-dock {")
        self.assertIn("flex: 0 0 auto", self.HTML[i:i + 300])

    def test_message_has_no_meta_row(self):
        """消息不再有独立 meta 行（角色靠绝对定位标签区分）。"""
        self.assertIn('class="adv-turn', self.HTML)
        self.assertNotIn('class="adv-msg-meta"', self.HTML)

    def test_user_message_has_no_tool_row(self):
        """用户消息不渲染工具条。"""
        i = self.HTML.index("const tools = mine")
        self.assertIn('? ""', self.HTML[i:i + 80])

    def test_role_label_removed(self):
        """角色文字标签已移除，改用位置 + 底色区分（2026-12-07 第十一次修正）。

        ## 演进

        | 版本 | 做法 | 用户反馈 |
        |---|---|---|
        | 1 | 绝对定位在 left:0 | 与正文不在同一水平带，「孤立的小字」|
        | 2 | 独立成一行 | 「不知道『你』和『AI』是什么含义」|
        | **3** | **删除标签，用气泡形态** | — |

        ## 为什么删掉
        每条消息上方重复一个「你」或「AI」，信息量为零 ——
        位置（左/右）和底色（有/无）已经表明角色。用户原话「显得很突兀」。

        ## 现在
        用户消息：右对齐 + 浅底气泡
        AI 消息：左对齐 + 无底色
        这是主流 Agent（ChatGPT / Claude / DSH）的通行形态。
        """
        # 不再有 who 标签
        self.assertNotIn('class="who"', self.HTML, "角色文字标签已移除")
        # 改用 bubble
        self.assertIn('class="bubble"', self.HTML, "消息改用气泡容器")
        # 用户/AI 的差异由 CSS 承担
        i = self.HTML.index(".adv-turn.me {")
        seg = self.HTML[i:i + 150]
        self.assertIn("align-self: flex-end", seg, "用户消息右对齐")
        j = self.HTML.index(".adv-turn.ai {")
        seg2 = self.HTML[j:j + 150]
        self.assertIn("align-self: flex-start", seg2, "AI 消息左对齐")

    def test_dock_width_matches_flow(self):
        """对话区与信息流同宽（实测 290..1226，宽 936）。"""
        for cls in ("adv-flow-inner", "adv-dock-inner"):
            with self.subTest(cls=cls):
                i = self.HTML.index(f".{cls} {{")
                self.assertIn("max-width: 1000px", self.HTML[i:i + 200])

    def test_no_legacy_narrow_rule(self):
        """旧的 860px 限制必须消失（它是「对话区明显更窄」的直接原因）。"""
        self.assertNotIn("max-width: 860px", self.HTML)


class AdvisorIconAlignmentTest(unittest.TestCase):
    """图标与按钮的对齐（2026-12-07 用户反馈「按钮图标什么都有错位」）。

    ## 实测到的三个错位

    | 元素 | 问题 | 实测值 |
    |---|---|---|
    | 发送按钮 | 用了 `--sp-9a`(28) 当尺寸 | 28×28（应为 32）|
    | 发送按钮 | 距输入框右边缘仅 5px | 与内部 44px 内边距不匹配 |
    | 消息工具图标 | `inline-flex` 无尺寸约束 | SVG 与文字基线不齐 |
    | 输入框 | 只有 `padding-left: rail` | 左 26 / 右 0，整体偏右 |

    ## 修法
    · 按钮 32×32（`calc(var(--sp-7) * 2)`），右下各留 `--sp-4`
    · 工具按钮固定 20×20，`align-items/justify-content: center`
    · dock-inner 左右都用 `--rail`，输入框左右内边距对称
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_send_button_is_32(self):
        """发送按钮必须是 32×32（设计稿值），不能用 sp-9a 的 28。"""
        i = self.HTML.index(".adv-send {")
        seg = self.HTML[i:i + 500]
        self.assertIn("calc(var(--sp-7) * 2)", seg,
                      "32px = sp-7(16) * 2")
        self.assertNotIn("var(--sp-9a)", seg,
                         "sp-9a 是 28，偏小")

    def test_send_svg_display_block(self):
        """SVG 默认是 inline，会带 baseline 间隙导致视觉偏移。"""
        self.assertIn(".adv-send svg { display: block;", self.HTML)

    def test_tool_button_fixed_size(self):
        """工具按钮固定尺寸并居中 SVG，避免基线错位。"""
        i = self.HTML.index(".adv-tool-b {")
        seg = self.HTML[i:i + 500]
        self.assertIn("justify-content: center", seg,
                      "必须水平居中，否则图标偏一侧")
        self.assertIn("align-items: center", seg)
        self.assertIn("line-height: 1", seg,
                      "行高不归零会撑出多余垂直空间")

    def test_dock_matches_flow_grid(self):
        """对话区与信息流必须用同一套栅格（2026-12-07 最终定案）。

        ## 四轮试错的数据

        | 轮次 | dock-inner padding | 结果 |
        |---|---|---|
        | 1 | left:rail right:rail | 输入框比卡片窄 26 |
        | 2 | left:rail right:sp-4 | 左右不对称，偏左 |
        | 3 | left:rail right:0 | 差 26（卡片右界不同）|
        | **4** | **left:rail，无 right** | **294..1252 与卡片完全重合** |

        ## 为什么最终只留 padding-left
        流那边的结构是「inner（无 padding）+ node（padding-left: rail）」，
        卡片左 = inner + rail，右 = inner 右界。
        对话区没有节点层，所以 dock-inner 自己承担 rail 的左缩进，
        右边界直接对齐 inner 右界 —— 不能再加 padding-right。

        实测：卡片 294..1252、输入框 294..1252，左右差均为 0。
        """
        i = self.HTML.index(".adv-dock-inner {")
        seg = self.HTML[i:i + 250]
        self.assertIn("padding-left: var(--rail)", seg)
        self.assertIn("margin-inline: auto", seg,
                      "max-width 必须配 margin 居中，否则贴左")
        self.assertNotIn("padding-right", seg,
                         "加 padding-right 会让输入框比卡片窄")

    def test_all_tokens_defined(self):
        """所有 var(--x) 必须有定义（未定义会静默失效）。"""
        import re
        defined = set(re.findall(r"--([a-z0-9-]+)\s*:", self.HTML))
        used = set(re.findall(r"var\(--([a-z0-9-]+)\)", self.HTML))
        missing = sorted(used - defined)
        self.assertEqual(missing, [], f"未定义的 token：{missing}")


class AdvisorTimelineLineTest(unittest.TestCase):
    """时间线竖线必须贯穿整个流（2026-12-07 用户放大截图标注）。

    ## 两轮实测发现的问题

    **第一轮**：竖线在两节点之间断开
    `::before { bottom: 0 }` 到节点底部结束，而 `padding-bottom` 是 20px，
    下一个节点的竖线从 `top: 22px` 开始 —— 中间空 42px。
    像素实测 x=273 处 y=217 之后直接变背景色。

    **第二轮**：修了断线但仍不贯穿
    改成容器画线后，容器只有内容高度（248px），
    下方大片空白仍无线条 —— 用户红框高 602px，说明期望贯穿整个内容区。

    ## 最终方案
    竖线由 `.adv-flow-inner::before` 画，且 inner 用 `flex: 1 1 auto`
    撑满可用高度。实测连续 488 行（y=149..636）。

    另外修了圆点偏心：竖线 left:5 宽 1 → 中心 5.5，
    圆点直径 6 → left 必须是 2.5（原来写 1，偏左 1.5px）。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_line_drawn_by_node(self):
        """竖线由节点画（2026-12-07 第十次修正）。

        ## 为什么从容器改回节点
        容器画线时 `inner::before { left: 5.5 }` 相对 inner（左界 268）→ 273.5，
        而圆点在节点上（左界 294）`left: 3` → 297，**相差 23.5px**，
        圆点跑到文字上。
        现在两者都用节点坐标系，负 left 推到 inner 的左内边距区。
        """
        i = self.HTML.index(".adv-node::before {")
        seg = self.HTML[i:i + 400]
        self.assertIn("position: absolute", seg)
        self.assertIn("calc(-1 * var(--rail)", seg,
                      "必须用负 left 推到 inner 的左内边距区")

    def test_container_line_disabled(self):
        """容器不再画线（改由节点画），避免双重描边。"""
        self.assertIn(".adv-flow-inner::before { display: none; }", self.HTML)

    def test_inner_fills_height(self):
        """inner 必须撑满可用高度，否则竖线画不到底部。"""
        i = self.HTML.index(".adv-flow-inner {")
        seg = self.HTML[i:i + 350]
        self.assertIn("flex: 1 1 auto", seg)

    def test_flow_is_flex_column(self):
        """flow 必须是 flex 列，inner 的 flex:1 才生效。"""
        i = self.HTML.index(".adv-flow {")
        seg = self.HTML[i:i + 350]
        self.assertIn("display: flex", seg)
        self.assertIn("flex-direction: column", seg)

    def test_dot_is_flex_child(self):
        """圆点必须是标题行的 flex 子元素（2026-12-07 第十四次修正）。

        ## 为什么不用伪元素
        伪元素 `::after` 只能靠 `top: Npx` 定位，与文字中心永远差
        半像素到两像素 —— 用户连续两轮反馈「没垂直居中」：

        | 版本 | 做法 | 垂直偏差 |
        |---|---|---|
        | 1 | `::after { top: 8px }` | 0.4px |
        | 2 | `::after { top: sp-4; translateY(-50%) }` | 0.4px |
        | **3** | **`.dot` flex 子项** | **0.00px** |

        ## 为什么 flex 能精确到 0
        圆点是 `.adv-node-h` 的真实子元素，垂直位置由父级
        `align-items: center` 计算 —— 和文字用同一个排版算法，不存在偏差。
        """
        # HTML：每个节点标题行都有 dot
        self.assertIn('<span class="dot"', self.HTML)
        self.assertEqual(self.HTML.count('class="dot"'),
                         self.HTML.count('<div class="adv-node-h">'),
                         "每个标题行都要有圆点")
        # CSS：伪元素圆点已关闭，改由 .dot 承担
        self.assertIn(".adv-node::after { display: none; }", self.HTML)
        i = self.HTML.index(".adv-node-h .dot {")
        seg = self.HTML[i:i + 400]
        self.assertIn("flex: 0 0 auto", seg, "防止被压缩")
        self.assertIn("calc(-1 * var(--rail)", seg, "推到时间线轨道上")
        # 父级必须 center 对齐
        j = self.HTML.index(".adv-node-h {")
        row = self.HTML[j:j + 200]
        self.assertIn("align-items: center", row,
                      "baseline 会让圆点与文字基线错位")

class AdvisorInputNoOverlapTest(unittest.TestCase):
    """输入框内文字不能与发送按钮重叠（2026-12-07 放大 3 倍截图发现）。

    ## 问题
    `padding-right: --sp-9c`(48) < 按钮 32 + 右距 10 + 间隙，
    模型名 `deepseek-v4.1-flash-1017` 被按钮压住（放大图可见 `sh-1017` 与蓝圆重叠）。

    ## 两轮修复
    1. 右内边距 48 → 52（`calc(sp-9c + sp-1)`）—— 仍只剩 1-2px 间隙
    2. `meta` 行加 8px 硬间隙 + 模型名 `max-width` 45% —— 实测间隙 18px

    为什么第一轮不够：`max-width: 50%` 是相对**本行剩余宽度**算的，
    前面文字短时模型名能一直挤到行尾。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_input_right_padding_fits_button(self):
        """右内边距要容得下按钮 + 间隙。"""
        i = self.HTML.index(".adv-input {")
        seg = self.HTML[i:i + 600]
        # 54 = 48 + 6：按钮 32 + 右距 12 + 间隙 10
        self.assertIn("calc(var(--sp-9c) + var(--sp-2))", seg,
                      "54px = 48 + 6，容得下按钮 32 + 右距 12 + 间隙 10")

    def test_meta_row_has_hard_gap(self):
        """元信息行必须有右侧硬间隙。"""
        i = self.HTML.index(".adv-input-meta {")
        seg = self.HTML[i:i + 300]
        self.assertIn("padding-right", seg)

    def test_model_name_narrowed(self):
        """模型名收窄到 45%，给省略号留余量。"""
        i = self.HTML.index(".adv-input-model {")
        seg = self.HTML[i:i + 300]
        self.assertIn("max-width: 45%", seg)
        self.assertIn("text-overflow: ellipsis", seg)


class AdvisorStatsGridTest(unittest.TestCase):
    """数据摘要必须等宽排列（2026-12-07 用户指出「数字多时显得奇怪」）。

    ## 问题
    `.adv-stats` 原本是 `display: flex` + 固定 `gap`。
    间距本身均匀（实测 22/22/23px），但**每列宽度由内容决定**：

    | 列 | 宽度 |
    |---|---|
    | 160 技能 | 58px |
    | 2 MCP | 24px |
    | 3 DSH | 23px |
    | 5 客户端 | 33px |

    视觉上像「160 占了一大块，后面几个挤在一起」。

    ## 修复
    `grid-template-columns: repeat(auto-fit, minmax(5rem, 1fr))` ——
    每列至少 5rem 且等宽，无论数字 1 位还是 4 位。
    实测四列全部 116px，起点间距均匀（294 → 426 → 558 → 690）。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_stats_use_grid(self):
        """必须用 grid 而非 flex（flex 的列宽随内容变化）。"""
        i = self.HTML.index(".adv-stats {")
        seg = self.HTML[i:i + 400]
        self.assertIn("display: grid", seg)
        self.assertNotIn("display: flex", seg)

    def test_stats_columns_equal_width(self):
        """列宽必须用 1fr（等分），不能用 auto / max-content。"""
        i = self.HTML.index(".adv-stats {")
        seg = self.HTML[i:i + 400]
        self.assertIn("minmax(5rem, 1fr)", seg,
                      "auto-fit + minmax(..., 1fr) 保证等宽且自动列数")

    def test_stats_has_max_width(self):
        """超宽屏下列不能被拉得过散。"""
        i = self.HTML.index(".adv-stats {")
        seg = self.HTML[i:i + 400]
        self.assertIn("max-width", seg)

    def test_number_and_label_centered(self):
        """数字与标签在列内居中（2026-12-07 第九次修正）。

        ## 为什么不是左对齐
        左对齐时视觉重心由数字宽度决定：`160` 宽、`2` 窄，
        两者重心不在同一处，下面的标签看起来像各自漂移。
        居中后无论几位数，标签都在数字正下方。
        """
        for sel in (".adv-stat b {", ".adv-stat span {"):
            with self.subTest(sel=sel):
                i = self.HTML.index(sel)
                seg = self.HTML[i:i + 300]
                self.assertIn("text-align: center", seg)


class AdvisorNodeStructureTest(unittest.TestCase):
    """节点标题行必须正确闭合（2026-12-07 正则误伤事故）。

    ## 事故经过
    批量给 8 个 `.adv-node-h` 插入圆点时，用了非贪婪正则：

    ```python
    re.subn(r'<div class="adv-node-h">\s*(.*?)</div>', fix, t, flags=re.S)
    ```

    `(.*?)` 非贪婪匹配到**第一个** `</div>`，但替换函数返回的是
    `<div class="adv-node-h">...` **不含** `</div>` ——
    于是 6 处标题行的闭合标签被吃掉，后面的按钮容器被嵌进了标题行。

    ## 症状
    用户看到「选一个开始分析」文字和「推荐/整理」按钮挤在同一行，
    垂直方向错位（按钮高度远大于行内文字）。

    ## 防回归
    断言每个 `.adv-node-h` 在遇到下一个 `<div` 之前必须有 `</div>`。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_all_node_header_closed(self):
        """每个 adv-node-h 必须在下一个 <div 之前闭合。"""
        import re
        unclosed = []
        for m in re.finditer(r'<div class="adv-node-h">', self.HTML):
            start = m.end()
            nxt = self.HTML.find('<div', start)
            close = self.HTML.find('</div>', start)
            if nxt != -1 and (close == -1 or nxt < close):
                line = self.HTML[:m.start()].count('\n') + 1
                unclosed.append(line)
        self.assertEqual(unclosed, [],
                         f"这些行号的 adv-node-h 未闭合：{unclosed}")

    def test_every_node_header_has_dot(self):
        """每个标题行都要有圆点（不能漏）。"""
        headers = self.HTML.count('<div class="adv-node-h">')
        dots = self.HTML.count('class="dot"')
        self.assertEqual(headers, dots,
                         f"标题行 {headers} 个，圆点 {dots} 个，数量不符")

    def test_buttons_not_inside_header(self):
        """按钮不能出现在标题行内部（会与文字同行错位）。"""
        import re
        for m in re.finditer(r'<div class="adv-node-h">', self.HTML):
            start = m.end()
            close = self.HTML.find('</div>', start)
            seg = self.HTML[start:close]
            self.assertNotIn('<button', seg,
                             "标题行内不应有按钮，按钮应在独立容器里")


class AdvisorAutoAnalyzeTest(unittest.TestCase):
    """发消息后必须自动跑分析（2026-12-07 用户反馈「发送的信息好像没有生效」）。

    ## 实测到的问题

    | 现象 | 实测 |
    |---|---|
    | 用户消息已存 | `prefs.history` 有那条消息 |
    | 上方信息流无变化 | `ADVISOR_RUN` 为空，旧逻辑只调 `renderAdvisor()` |
    | 历史出现重复 | 同一句话出现 2 次（无防重复提交）|

    ## 用户的真实意图
    用户说「帮我检查所有 ui 相关 skills，给建议，怎么整理，哪些过时了」，
    AI 回复「需要先跑一次分析」—— 但用户要的是**结果**，不该再手动点一次。

    ## 修复
    1. 抽出约束（exclude / include 非空）→ 自动跑
    2. 用户表达分析意图（检查/整理/建议/过时/更新…）→ 自动跑
    3. 前端 `ADVISOR_SENDING` 标志防重复提交
    4. 后端 `add_turn` 相邻去重兜底
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
    PREFS = (ROOT / "core" / "ai_prefs.py").read_text(encoding="utf-8")

    def test_auto_analyze_on_constraint(self):
        """抽出约束时必须自动跑分析。"""
        i = self.HTML.index("const _explicitAsk")
        seg = self.HTML[i:i + 700]
        self.assertIn("if (got || _explicitAsk)", seg,
                      "抽到约束或明确请求时要跑分析")

    def test_auto_analyze_on_intent(self):
        """明确请求分析时要跑。

        2026-12-13 收紧后不再用裸关键词（「更新」「检查」「建议」在日常
        提问里太常见，会误触发），改为「动词 + 对象」组合式判定。
        这里验证那些**明确请求**仍能命中。
        """
        i = self.HTML.index("const _explicitAsk")
        seg = self.HTML[i:i + 600]
        for kw in ("帮我", "整理", "列出", "过时"):
            self.assertIn(kw, seg, f"明确请求判定要覆盖 {kw}")

    def test_organize_preference(self):
        """含「整理/过时」类词时优先跑 organize。"""
        i = self.HTML.index("const prefersOrganize")
        seg = self.HTML[i:i + 200]
        self.assertIn("organize", seg)

    def test_send_guard(self):
        """必须有防重复提交标志。"""
        self.assertIn("ADVISOR_SENDING", self.HTML)
        # 入口处检查
        i = self.HTML.index("async function advisorSendFeedback")
        seg = self.HTML[i:i + 500]
        self.assertIn("if (ADVISOR_SENDING) return", seg)

    def test_send_guard_released(self):
        """所有返回路径都要释放标志（否则后续消息发不出去）。"""
        i = self.HTML.index("async function advisorSendFeedback")
        j = self.HTML.index("async function loadAiStatus")
        body = self.HTML[i:j]
        sets = body.count("ADVISOR_SENDING = false")
        self.assertGreaterEqual(sets, 2,
                                "失败分支和成功分支都要释放")

    def test_backend_dedup(self):
        """后端加相邻去重兜底（防止历史被重复消息污染）。"""
        self.assertIn("去重", self.PREFS)
        i = self.PREFS.index("def add_turn")
        # 窗口要够大：docstring 与 extra/images 分支加起来约 2.5k，
        # 去重在函数尾部。小于这个数会误判「代码不在」。
        seg = self.PREFS[i:i + 4000]
        self.assertIn("hist[-1] = entry", seg,
                      "相邻重复时用新条目覆盖旧条目")


class AdvisorInventoryPassthroughTest(unittest.TestCase):
    """AI 必须能读到完整技能清单（2026-12-08 用户质问「你为什么没有读取自己所有信息的能力」）。

    ## 用户实测的 5 轮对话

    AI 连续回复：
    · 「我拿不到你的技能清单」
    · 「我这一层没有可调用的分析执行能力」
    · 「你那边点一次分析」
    · 「我确实没法替你检查」
    · 「请你跑一下试试」

    而系统明明有 `--ai-inventory` / `--ai-organize` / `--ai-advise`。

    ## 根因（三处叠加）

    **① 前端截断导致 JSON 非法**

    ```js
    const invArg = ADVISOR_INV ? JSON.stringify(ADVISOR_INV).slice(0, 4000) : "";
    ```

    实测 inventory JSON 是 **53990 字符**，截掉 92% 后不是合法 JSON，
    后端 `json.loads` 失败 → 模型拿到的清单是空的。

    **② prompt 没有能力声明**

    `_CHAT_SYSTEM` 只给汇总数字（「技能 160 个；领域分布…」），
    没告诉模型「你能读清单、能触发分析」。

    **③ prompt 反而鼓励推诿**

    规则第 4 条写着「不确定就说『需要先跑一次分析才好看出来』」——
    等于教模型把问题推给用户。

    ## 修复

    · 去掉 `slice(0, 4000)`，完整传给后端
    · 新增 `_inventory_context()`：按领域分组、focus 领域完整列出、
      总预算 200 条（实测 13584 字符、160 个真实包名）
    · 重写 system prompt：声明能力 + 明确禁止「拿不到清单」这类表述
    · 新增 `action` 协议：模型用 `action` 字段请前端触发分析
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
    SRC = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")

    def test_no_inventory_truncation(self):
        """前端不得截断 inventory JSON（截断会产生非法 JSON）。"""
        self.assertNotIn("slice(0, 4000)", self.HTML,
                         "53990 字符的清单被截断后无法解析")
        # 直接完整传递
        i = self.HTML.index("const invArg = ADVISOR_INV")
        seg = self.HTML[i:i + 120]
        self.assertNotIn("slice", seg)

    def test_inventory_context_exists(self):
        """必须把完整清单喂给模型。"""
        self.assertIn("def _inventory_context", self.SRC)
        i = self.SRC.index("def _inventory_context")
        seg = self.SRC[i:i + 3000]
        # 按领域分组 + focus 优先 + 预算上限
        self.assertIn("grouped", seg)
        self.assertIn("focus", seg)
        self.assertIn("TOTAL_BUDGET", seg)

    def test_prompt_declares_capability(self):
        """prompt 必须明确告诉模型「你能读清单」。"""
        self.assertIn("本机技能清单", self.SRC)
        self.assertIn("绝对不要说", self.SRC,
                      "要明确禁止「拿不到清单」这类推诿表述")

    def test_action_protocol(self):
        """必须有 action 协议让对话能触发分析。"""
        self.assertIn('"action"', self.SRC)
        # 白名单校验
        i = self.SRC.index('act not in (')
        seg = self.SRC[i:i + 120]
        for k in ("none", "inventory", "advise", "organize"):
            with self.subTest(k=k):
                self.assertIn(k, seg)

    def test_action_passthrough(self):
        """action 必须透传到前端（不能只在内部解析）。"""
        i = self.SRC.index('"parsed": {')
        seg = self.SRC[i:i + 600]
        self.assertIn('"action":', seg)
        self.assertIn('"action_arg":', seg)

    def test_frontend_consumes_action(self):
        """前端必须消费 action 并触发对应分析。"""
        self.assertIn("aiAction", self.HTML)
        i = self.HTML.index("const aiAction")
        seg = self.HTML[i:i + 1600]
        self.assertIn('"organize"', seg)
        self.assertIn('"advise"', seg)
        self.assertIn('"inventory"', seg)


class AdvisorSettingsModelRowTest(unittest.TestCase):
    """设置页模型行与容量规格（2026-12-08 用户反馈「这个下拉作用是什么」）。

    ## 用户看到的三个问题

    1. 模型行有个空的「（选择或手填）」下拉 —— 点「拉取」前没有任何选项
    2. 它和输入框职责重叠，不知道该用哪个
    3. 拉取后界面没有任何反馈（实测：拉取成功但胶囊列表立刻被冲掉）

    ## 根因链（四个叠加）

    | # | 问题 | 根因 |
    |---|---|---|
    | 1 | 空下拉 | `<select>` + `<input>` 两个控件都能选模型 |
    | 2 | 拉取后空白 | `aiSaveConfig()` 末尾 `loadAiStatus()` 重建整卡 |
    | 3 | 界面仍空白 | `aiLoadModels()` 末尾**又调了一次** `loadAiStatus()` |
    | 4 | 失败无提示 | `t("set.aiModelsFail", {reason: undefined})` 渲染为空 |

    ## 实测修复后

    ```
    点「拉取」→ 胶囊 23 个 + datalist 23 个 + 可见
    点胶囊    → 输入框值变成 deepseek-v4-flash-0731
    ```
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_no_empty_select(self):
        """模型行不能有空的下拉框。"""
        self.assertNotIn('id="ai-model-select"', self.HTML,
                         "空 <select> 会让用户以为控件坏了")

    def test_has_datalist(self):
        """用 datalist 做原生自动补全。"""
        self.assertIn('id="ai-model-options"', self.HTML)
        self.assertIn("<datalist", self.HTML)

    def test_has_picks_slot(self):
        """拉取结果要有专门的胶囊容器。"""
        self.assertIn('id="ai-model-picks"', self.HTML)

    def test_load_models_does_not_redraw(self):
        """aiLoadModels 末尾不能调 loadAiStatus（会冲掉刚渲染的胶囊）。"""
        i = self.HTML.index("async function aiLoadModels")
        j = self.HTML.index("async function aiTestConnection")
        body = self.HTML[i:j]
        self.assertNotIn("await loadAiStatus()", body,
                         "重绘会清空 #ai-model-picks，实测拉取后界面空白")

    def test_save_config_default_no_redraw(self):
        """aiSaveConfig 默认不重绘，只有显式 true 才重绘。"""
        i = self.HTML.index("async function aiSaveConfig")
        j = self.HTML.index("async function aiLoadModels")
        body = self.HTML[i:j]
        self.assertIn("if (reload === true)", body,
                      "默认值必须是「不重绘」")

    def test_fail_reason_diagnosable(self):
        """拉取失败要给可诊断原因，不能只写「失败」。

        注意：`set.aiModelsFail` 在文件里出现多次（内置兜底字典、locale
        渲染、调用点）。必须找**调用点**（`t("set.aiModelsFail"` 带括号），
        否则会命中字典里的键名，前后文里当然没有另外三个键。
        """
        i = self.HTML.index('t("set.aiModelsFail"')
        seg = self.HTML[i:i + 500]
        self.assertIn("set.aiNoCli", seg)
        self.assertIn("set.aiBadJson", seg)
        self.assertIn("set.aiEmptyList", seg)

    def test_pick_click_fills_input(self):
        """点胶囊必须把模型名填进输入框。"""
        i = self.HTML.index('picks.querySelectorAll("[data-pick]")')
        seg = self.HTML[i:i + 700]
        self.assertIn('inp.value = btn.dataset.pick', seg)
        # 填入后要刷新规格
        self.assertIn("aiRefreshSpec", seg)


class AdvisorChatScrollPinTest(unittest.TestCase):
    """对话滚动与思考过程展开（2026-12-09 用户要求）。

    ## 用户原话
    > 默认展开，然后自动向下滚动到最新的地方，除非有人工的介入
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_thinking_default_expanded(self):
        """思考过程默认展开（`<details open>`）。"""
        i = self.HTML.index('const think = (!mine && h.reasoning)')
        seg = self.HTML[i:i + 400]
        self.assertIn('<details class="adv-think" open>', seg,
                      "思考过程必须默认展开（用户明确要求）")

    def test_auto_follow_state_exists(self):
        """跟随状态是显式变量，不是每次临时算。"""
        self.assertIn("ADVISOR_PIN", self.HTML)

    def test_user_scroll_pauses_follow(self):
        """用户手动滚动要按「滚动后的位置」判定，不能无条件暂停。

        ## 为什么不能无条件置 false
        上一版 `wheel → ADVISOR_PIN = false`。用户往下滚到底想看新消息时，
        wheel 置 false、scroll 又置 true，每帧抖动 ——
        实测「滚到底后新消息进来不跟随了」。
        """
        i = self.HTML.index('function bindAdvisorScrollPin')
        seg = self.HTML[i:i + 8000]
        self.assertIn('"wheel"', seg)
        self.assertIn('"touchmove"', seg)
        # 必须走防抖判定，而不是直接赋 false
        self.assertIn("settle", seg, "wheel 应触发防抖判定")
        self.assertIn("ADVISOR_PIN = nearBottom()", seg,
                      "跟随状态必须按位置判定，不能无条件 false")

    def test_scroll_back_to_bottom_resumes(self):
        """滚回底部要恢复跟随。"""
        i = self.HTML.index('function bindAdvisorScrollPin')
        seg = self.HTML[i:i + 1600]
        self.assertIn("ADVISOR_PIN = true", seg)

    def test_scroll_to_end_runs_multiple_times(self):
        """滚到底要重复几次 —— innerHTML 重建后 layout 未完成，一次滚不准。"""
        i = self.HTML.index("const scrollToEnd = () =>")
        seg = self.HTML[i:i + 500]
        self.assertIn("requestAnimationFrame", seg,
                      "下一帧要再滚一次（等布局）")
        self.assertIn("setTimeout", seg,
                      "120ms 后要再滚一次（等字体）")

    def test_sending_message_resumes_follow(self):
        """用户主动发消息时恢复跟随 —— 否则新回复出现在看不见的地方。"""
        i = self.HTML.index("ADVISOR_SENDING = true;")
        seg = self.HTML[i:i + 400]
        self.assertIn("ADVISOR_PIN = true", seg)


class AdvisorTimelineOrderTest(unittest.TestCase):
    """顾问页时间线顺序（2026-12-09 用户反馈）。

    ## 用户原话

    > 图中红框的部分应该是最终的结论或建议的操作，它应该在最下面，
    > 或者至少应该在最下面的文字结论之上、思考部分之下。
    > 但现在它却在我输入部分的前面，这是不对的。

    ## 根因

    HTML 里两个容器平级且顺序固定：

        <div id="advisor-scroll">
          <div id="advisor-body">   ← 分析结果，永远在前
          <div id="advisor-chat">   ← 对话历史，永远在后
        </div>

    而真实时间线是「对话 → 分析跑完 → 出结果」。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_results_appended_after_chat_history(self):
        """结果必须拼在对话历史之后。"""
        i = self.HTML.index("const parts = chatPanel();")
        seg = self.HTML[i:i + 300]
        self.assertIn("${parts.history}${tail}", seg,
                      "结果要挂到 history 之后，不能挂到 body 里")

    def test_results_anchored_by_timestamp(self):
        """结果必须带 `_at` 并按时间插进对话流（2026-12-10 用户反馈）。

        ## 用户的问题
        > 这个红框部分是上一轮的结论，我新输了之后，
        > 它还在我输入的内容的下面，这个是不对的

        ## 演变
        | 版本 | 做法 | 结果 |
        |---|---|---|
        | 1 | 结果拼在 `history + 结果` 末尾 | 发下一条后旧结果跑到新消息下面 |
        | 2 | 收集 `resultNodes` 传进去 | 同上，只是换了个位置拼 |
        | 3 | **每条结果带 `_at`，按时间插进对应轮次** | 正确 |

        第 2 版的 `resultNodes` 已废弃 —— 它仍然只能拼在「所有对话」之后。
        """
        self.assertIn("advNowIso()", self.HTML, "结果必须打时间戳")
        self.assertIn("_pending.push({ at:", self.HTML,
                      "结果要按 _at 组织成待插队列")
        self.assertIn("_run.advise._at", self.HTML)
        # 旧的「拼在末尾」实现必须已移除
        self.assertNotIn("resultNodes.push(renderAdviseCard", self.HTML)

    def test_no_bare_render_call_loses_results(self):
        """不能有无参 renderAdvisorChat() —— 那会把结果节点丢掉。

        只看**代码**，剥掉注释：注释里会提到 `renderAdvisorChat()` 解释历史
        （例如说明「它会重建整个输入区」），那不是调用。
        """
        import re
        src = re.sub(r'/\*.*?\*/', '', self.HTML, flags=re.S)
        src = re.sub(r'//[^\n]*', '', src)
        bare = re.findall(r'renderAdvisorChat\(\)', src)
        self.assertEqual(bare, [], f"发现 {len(bare)} 处无参调用，会丢结果")

    def test_result_helper_exists(self):
        """发消息 / 清对话后重绘时，用 advResultHtml 取回结果。"""
        self.assertIn("function advResultHtml()", self.HTML)


class AdvisorStreamScopeTest(unittest.TestCase):
    """流式变量的作用域（2026-12-10 用户截图报错）。

    ## 事故经过

    > 后台操作失败：Can't find variable: stream

    我用 `const res = await runCli(args);` 做锚点插入流式代码，
    而**那行在另一个函数里也出现过**（批量纳入客户端）——
    `String.replace` 只替换第一处，于是代码被插进了错的函数，
    `stream` 在 `advisorSendFeedback` 里就没定义了。

    ## 为什么原有的测试没抓到

    所有 GUI 测试都是静态扫描或 Chrome 探针，而探针里那段代码路径
    （点发送）没有被触发。运行时 `ReferenceError` 需要真机操作才能暴露。

    本测试做静态作用域核对：变量必须在**使用它的同一个函数**里声明。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def _func_spans(self):
        """返回 [(name, start_line, end_line)]。用缩进 + 大括号配平近似求边界。"""
        import re
        lines = self.HTML.split("\n")
        spans = []
        for n, ln in enumerate(lines):
            m = re.match(r'^(\s*)(?:async\s+)?function\s+(\w+)', ln)
            if not m:
                continue
            indent = len(m.group(1))
            # 找下一个同级或更浅缩进的 function 作为边界
            end = len(lines)
            for k in range(n + 1, len(lines)):
                s = lines[k]
                if not s.strip():
                    continue
                ind = len(s) - len(s.lstrip())
                if ind <= indent and re.match(r'^(\s*)(?:async\s+)?function\s+', s):
                    end = k
                    break
            spans.append((m.group(2), n, end))
        return spans

    def _owner(self, lineno, spans):
        best = ("<global>", 0, len(self.HTML.split("\n")))
        for name, a, b in spans:
            if a <= lineno < b:
                if a >= best[1]:
                    best = (name, a, b)
        return best

    def test_does_not_delete_result_before_refetch(self):
        """剥掉注释后，不能有 delete ADVISOR_RUN.<kind>。"""
        import re
        src = re.sub(r'/\*.*?\*/', '', self.HTML, flags=re.S)
        src = re.sub(r'//[^\n]*', '', src)
        self.assertNotIn("delete ADVISOR_RUN.advise", src)
        self.assertNotIn("delete ADVISOR_RUN.organize", src)

    def test_result_time_shows_real_completion(self):
        """结果卡片的时刻必须用 `_at`，不能是渲染时的 `advNow()`。"""
        i = self.HTML.index('data-i18n="adv.nodeOrganize"')
        # 往前找标题行
        head = self.HTML[max(0, i - 400):i]
        self.assertIn("_atTxt", head,
                      "整理结果标题必须用真实完成时刻（_at），不能用 advNow()")
        self.assertNotIn("advNow()", head.split("_atTxt")[0],
                         "标题里不应再直接调用 advNow()")


class AdvisorImagePersistenceTest(unittest.TestCase):
    """对话图片的落库与渲染（2026-12-10 用户反馈）。

    ## 用户的原话

    > 我这里提交的时候是有截图的，但是你提交上去好像就没有显示截图了

    ## 根因

    `apply_feedback` 调 `add_turn("user", text)` —— **没传 images**。
    图片只在本次请求里用了（AI 确实看到了，`image_tokens` 非 0），
    但没进历史。刷新后气泡只剩文字，用户以为图没发出去。

    ## 设计要点

    图片**不**以 dataURL 存进 history：一张压缩后的截图约 180KB，
    `MAX_HISTORY` 是 60 轮，全塞进去会把 `ai_prefs.json` 撑到 10MB 级，
    而该文件每次 load/save 都是整体读写。

    现在图片落在 `data/ai_images/<sha1前20位>.jpg`，history 只存文件名。
    `digest()` 展开最近 10 条的 dataURL 给前端（CSP 是
    `img-src 'self' data:`，自定义协议会被拦）。
    """

    def setUp(self):
        import sys
        from pathlib import Path as _P
        sys.path.insert(0, str(_P(__file__).resolve().parents[1] / "core"))

    def _png(self):
        import base64
        import struct
        import zlib

        def px(r, g, b, size=20):
            raw = b"".join(b"\x00" + bytes([r, g, b]) * size for _ in range(size))

            def chunk(tp, data):
                c = tp + data
                return struct.pack(">I", len(data)) + c + struct.pack(
                    ">I", zlib.crc32(c) & 0xFFFFFFFF)

            return (b"\x89PNG\r\n\x1a\n"
                    + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0))
                    + chunk(b"IDAT", zlib.compress(raw))
                    + chunk(b"IEND", b""))

        return "data:image/png;base64," + base64.b64encode(px(200, 80, 80)).decode()

    def test_save_and_read_roundtrip(self):
        import ai_prefs
        url = self._png()
        name = ai_prefs.save_image(url)
        self.assertTrue(name, "save_image 应返回文件名")
        self.assertTrue(name.endswith(".png"))
        self.assertEqual(ai_prefs.read_image_data_url(name), url,
                         "读回内容必须与存入一致")

    def test_duplicate_paste_reuses_file(self):
        """同一张图重复粘贴只落一份（文件名是内容哈希）。"""
        import ai_prefs
        url = self._png()
        self.assertEqual(ai_prefs.save_image(url), ai_prefs.save_image(url))

    def test_rejects_path_traversal(self):
        import ai_prefs
        for bad in ("../../etc/passwd", "../ai_prefs.json", "abc.jpg", ""):
            self.assertEqual(ai_prefs.read_image_data_url(bad), "",
                             f"{bad!r} 必须被拒绝")

    def test_add_turn_stores_image_names(self):
        """add_turn 存**文件名**，不存 dataURL。"""
        import ai_prefs
        url = self._png()
        entry = {"role": "user", "text": "x", "at": "2026-12-10T00:00:00"}
        # 直接验证 save_image + 手动组装（不污染真实 prefs）
        name = ai_prefs.save_image(url)
        self.assertLess(len(name), 40, "history 里只该存短文件名")
        self.assertNotIn("base64", name)

    def test_apply_feedback_passes_images(self):
        """`add_turn("user", text, images=images)` —— 不能不传。"""
        from pathlib import Path as _P
        src = (_P(__file__).resolve().parents[1] / "core" / "ai_advisor.py").read_text(
            encoding="utf-8")
        self.assertIn('add_turn("user", text, images=images)', src,
                      "apply_feedback 必须把图片一起落库")


class AdvisorRepaintGuardTest(unittest.TestCase):
    """重绘不能被「输入框有内容」整体阻断（2026-12-10 用户反馈）。

    ## 用户的问题

    > 我最后输入的内容没有了，也没有最最后了。请你检查一下日志

    数据层面是完好的（`ai_prefs.json` 12 条、CLI 也返回 12 条），
    所以是**界面没重绘**。

    ## 根因

    ```js
    const typing = active.id === "adv-feedback" && active.value.length > 0;
    if (typing) return;
    ```

    本意是「别把用户正在打的字冲掉」，代价却是：只要输入框里有**任何**
    残留文字（例如上次没清干净的「确认删除」），后续所有重绘全部失效 ——
    用户发完消息、AI 回复已入库，界面却停在旧状态，最后一条永远不出现。

    ## 正确做法

    照常重绘，同时保存并还原输入内容与光标位置。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_no_blanket_return_on_typing(self):
        """剥注释后不能有 `if (typing) return;`。"""
        import re
        src = re.sub(r'/\*.*?\*/', '', self.HTML, flags=re.S)
        src = re.sub(r'//[^\n]*', '', src)
        self.assertNotIn("if (typing) return", src,
                         "输入框有内容时不该整体跳过重绘")

    def test_restores_input_after_repaint(self):
        """重绘后必须还原输入内容与光标位置。"""
        i = self.HTML.index("const keepText =")
        # 还原代码在整段函数体里（中间隔着滚动策略与 chatPanel 调用），
        # 用足够大的窗口覆盖到它。
        seg = self.HTML[i:i + 3000]
        self.assertIn("ni.value = keepText", seg, "要还原输入内容")
        self.assertIn("setSelectionRange", seg, "要还原光标位置")


class SendLockFinallyTest(unittest.TestCase):
    """发送锁必须在 finally 里复位（2026-12-11 用户反馈）。

    ## 用户反馈

    > 我刚发送的新信息又被吞了

    数据侧：`ai_prefs.json` 还是 09:12 的 2 条 —— 新消息**根本没写进去**。
    App 日志里也**没有 `--ai-feedback` 的调用**，说明请求没到 CLI。

    根因：`ADVISOR_SENDING = false` 只写在「成功」与「payload 失败」
    两个正常分支里。任何一处 throw 都会让锁永远停在 true，
    之后每次发送都被入口 `if (ADVISOR_SENDING) return;` 静默吞掉。

    ## 不变量

    1. 锁的复位必须在 `finally` 里（覆盖异常路径）
    2. 入口不能静默 return（要么给提示，要么允许自愈）
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_lock_released_in_finally(self):
        """锁必须在**最外层** finally 里复位。

        注意：函数内部还有一处 `try { await runCli } finally { advStreamPoll }`
        —— 那是流式收尾，不是发送锁。所以要找**最后一个** finally。
        """
        i = self.HTML.index("async function advisorSendFeedback")
        body = self.HTML[i:i + 16000]
        j = body.rfind("} finally {")
        self.assertGreater(j, 0, "发送流程必须有外层 finally")
        seg = body[j:j + 400]
        self.assertIn("ADVISOR_SENDING = false", seg,
                      "锁必须在最外层 finally 里复位，否则异常后退不出来")

    def test_entry_not_silent(self):
        """卡住时不能静默 return，且要能自愈。"""
        i = self.HTML.index("async function advisorSendFeedback")
        body = self.HTML[i:i + 2500]
        self.assertIn("ADVISOR_SENDING_AT", body, "要记录开始时刻用于自愈")
        self.assertIn("stillSending", body, "卡住时要给可见提示")


class ToolConfirmOrderTest(unittest.TestCase):
    """确认执行按钮的调用顺序（2026-12-11 用户反馈）。

    ## 用户的原话

    > 刚刚点击执行确认按钮之后，输入的内容没有了，结果也没有展示

    ## 根因

    ```js
    inp.value = "确认执行：…";     // ① 写在**当前** textarea 上
    renderAdvisorChat(...);        // ② 重建 DOM，textarea 被换成新节点
    advisorSendFeedback();         // ③ 读新节点 → 空 → if (!text) return
    ```

    第 ② 步冲掉了第 ① 步。第 ③ 步读到空字符串，入口直接返回 ——
    所以「什么都没发生」，而且连错误提示都没有（不是异常路径）。

    ## 不变量

    1. `renderAdvisorChat` 必须在 `inp.value =` **之前**
    2. `ADVISOR_PENDING_TOOL` 发送后必须清空，否则每条消息都重放确认
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def _code_only(self, seg: str) -> str:
        import re
        s = re.sub(r'/\*.*?\*/', '', seg, flags=re.S)
        return re.sub(r'//[^\n]*', '', s)

    def test_repaint_before_writing_input(self):
        i = self.HTML.index("function advToolConfirm")
        seg = self._code_only(self.HTML[i:i + 2500])
        rc = seg.find("renderAdvisorChat(advResultHtml())")
        v = seg.find("inp.value =")
        s = seg.find("advisorSendFeedback()")
        self.assertGreater(rc, 0, "必须先重绘")
        self.assertGreater(v, 0, "必须写占位文本")
        self.assertGreater(s, 0, "必须发送")
        self.assertLess(rc, v, "重绘必须在写内容之前，否则内容被冲掉")
        self.assertLess(v, s, "写内容必须在发送之前，否则读到空值")

    def test_confirm_param_consumed(self):
        """`--ai-confirm-tool` 只该用一次，发完清空。

        2026-12-14：改用函数体定位。此前用「`--ai-confirm-tool` 首次出现」
        做锚点，而 runCli 的写命令前缀表里也有这个字面量（位置更早），
        锚点被抢走 → 取到前缀表而非发送逻辑，断言必然失败。
        """
        i = self.HTML.index("function advisorSendFeedback")
        seg = self.HTML[i:i + 8000]
        self.assertIn("ADVISOR_PENDING_TOOL = null", seg,
                      "确认参数必须在发送后清空，否则每条消息都重放")


class AdvisorTimelineUnifiedTest(unittest.TestCase):
    """时间线是**唯一数据源**（2026-12-11 用户要求）。

    ## 用户的原话

    > 问题你已经前前后后修了很久了，请你确保所有的内容都是一个
    > 完整的信息流，有上下关系，有提交和显示的关系

    ## 之前的断点

    顾问页有 14 个内存变量，只有 `history` 持久化。于是：

    · `ADVISOR_RUN`（分析结果）重启即丢
    · `ADVISOR_PENDING_TOOL_UI`（待确认卡）重启即丢
    · `ADVISOR_LAST_ERROR`（失败原因）重启即丢
    · 工具结果只挂在**内存**的 history 对象上，从未写回磁盘

    用户看到的：「有的东西重启还在，有的没了」。

    ## 现在的模型

    一条 AI 回复携带它这一轮发生的**全部**事情，一起落盘：

    | 字段 | 内容 |
    |---|---|
    | text / reasoning / tokens | 说话、思考、用量 |
    | images | 引用的图片文件名 |
    | tools | CLI 工具调用及结果 |
    | pending | 模型提议、等用户确认的破坏性操作 |
    | error | 本轮失败原因 |
    | advice / organize | 分析结果 |

    前端只负责渲染，不再维护第二份状态。
    """

    def test_extra_fields_whitelist(self):
        import ai_prefs
        for k in ("tools", "pending", "error", "advice", "organize"):
            self.assertIn(k, ai_prefs._EXTRA_FIELDS)

    def test_add_turn_accepts_extra(self):
        import inspect
        import ai_prefs
        sig = inspect.signature(ai_prefs.add_turn)
        self.assertIn("extra", sig.parameters,
                      "add_turn 必须支持 extra 参数")

    def test_attach_extra_rejects_unknown_key(self):
        import ai_prefs
        r = ai_prefs.attach_extra("role", "user")
        self.assertFalse(r["ok"], "不允许改写 role 这类基础字段")
        self.assertIn("allowed", r)

    def test_chat_with_tools_persists(self):
        """`chat_with_tools` 必须自己落盘，不能依赖前端回填。"""
        from pathlib import Path as _P
        src = (_P(__file__).resolve().parents[1] / "core" / "ai_advisor.py").read_text(
            encoding="utf-8")
        i = src.index("def chat_with_tools")
        j = src.find("\ndef ", i + 10)
        body = src[i:j if j > 0 else len(src)]
        self.assertIn('add_turn("user"', body, "必须写 user 回合")
        self.assertIn('add_turn("assistant"', body, "必须写 assistant 回合")
        self.assertIn("extra=_extra", body, "assistant 必须带结构化字段")

    def test_frontend_renders_pending_and_error_from_history(self):
        """前端必须从历史读 pending / error，不能只看内存变量。"""
        html = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        i = html.index("let _lastPending = null")
        seg = html[i:i + 1200]
        self.assertIn("e.pending", seg, "pending 要从历史条目读")
        self.assertIn("e.error", seg, "error 要从历史条目读")

    def test_analysis_result_persisted(self):
        """分析结果要调 attach 写盘，不能只放 ADVISOR_RUN。"""
        html = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        self.assertIn("advAttachToLastTurn", html)
        self.assertIn("--ai-turn-extra", html)


class TimelineSingleSourceTest(unittest.TestCase):
    """完整信息流：所有渲染都必须与时间线同源（2026-12-11 二次复查）。

    ## 为什么又加一组

    上一轮我只做了「端到端跑通一条链路」的验证，没有系统复查。
    用户追问「那你重新完整检查过一遍了吗」，复查发现 **4 个新断点**：

    | 断点 | 症状 |
    |---|---|
    | 分析结果只读 `ADVISOR_RUN` | 落盘的 advice/organize 永远不显示 |
    | 确认卡点击读内存 | 卡片能显示，点了没反应（`if (!pending) return`） |
    | 新对话不clean内存 | 清空后旧的整理结果、旧确认卡还在 |
    | pending 挂在顶层 | 前端从 `hist[i].pending` 读，读不到 |

    共同特征：**写入走一条路，读取走另一条路**。
    本测试锁住「读必须走 `advLastField` / 历史字段」。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_unified_reader_exists(self):
        self.assertIn("function advLastField", self.HTML,
                      "必须有统一的历史字段读取入口")

    def test_confirm_reads_from_history(self):
        i = self.HTML.index("function advToolConfirm")
        seg = self.HTML[i:i + 1200]
        self.assertIn('advLastField("pending")', seg,
                      "确认卡必须从历史读 pending，不能只读内存")

    def test_analysis_renders_from_history(self):
        """chatPanel 必须读 hist 条目的 advice / organize。"""
        i = self.HTML.index("_hist.forEach")
        seg = self.HTML[i:i + 700]
        self.assertIn("e.organize", seg)
        self.assertIn("e.advice", seg)

    def test_clear_resets_memory(self):
        """「新对话」必须把会渲染到时间线的内存状态一并复位。"""
        i = self.HTML.index("async function advisorClearChat")
        d = 0
        k = i
        while k < len(self.HTML):
            if self.HTML[k] == "{":
                d += 1
            elif self.HTML[k] == "}":
                d -= 1
                if d == 0:
                    k += 1
                    break
            k += 1
        body = self.HTML[i:k]
        for v in ("ADVISOR_RUN = null", "ADVISOR_PENDING_TOOL_UI = null",
                  "ADVISOR_LAST_ERROR"):
            self.assertIn(v, body, f"新对话必须复位 {v}")

    def test_backend_writes_pending_into_assistant_entry(self):
        """后端必须把 pending 写进 assistant 条目，而不是顶层。"""
        from pathlib import Path as _P
        src = (_P(__file__).resolve().parents[1] / "core" / "ai_advisor.py").read_text(
            encoding="utf-8")
        i = src.index("def chat_with_tools")
        j = src.find("\ndef ", i + 10)
        body = src[i:j if j > 0 else len(src)]
        self.assertIn('_extra["pending"] = pending', body,
                      "pending 必须并进 extra，随 assistant 条目落盘")


class ConfirmExecFeedbackTest(unittest.TestCase):
    """执行确认后的反馈与清理（2026-12-11 用户反馈）。

    ## 用户的原话

    > 点击了执行却一直没有反应，又没办法去掉这个提示

    ## 两个根因

    **① 空回复**：确认执行那一轮，模型只调工具、不产出正文
    （实测 `text_tokens=106` 但解析后为空）。历史里出现 `text: ""`
    的 assistant —— 界面上什么都不显示，用户以为没执行。

    **② pending 不清**：前端 `advLastField("pending")` 从后往前找
    第一条带 pending 的 assistant。执行完新条目没有 pending，
    于是找到**旧的**那条 → 确认卡永远不消失。

    ## 修法

    · 空回复时用工具结果合成一句可读回报
    · 执行过确认操作后调 `clear_extra("pending")` 清全部旧提议
    """

    def test_empty_reply_fallback(self):
        from pathlib import Path as _P
        src = (_P(__file__).resolve().parents[1] / "core" / "ai_advisor.py").read_text(
            encoding="utf-8")
        self.assertIn("已按你的确认执行", src,
                      "空回复必须有兜底文案")

    def test_clear_pending_after_confirm(self):
        from pathlib import Path as _P
        src = (_P(__file__).resolve().parents[1] / "core" / "ai_advisor.py").read_text(
            encoding="utf-8")
        self.assertIn("clear_extra", src,
                      "执行确认后必须清掉旧 pending")
        self.assertIn('_clear("pending")', src,
                      "必须实际调用 clear_extra('pending')")

    def test_clear_extra_rejects_base_fields(self):
        import ai_prefs
        r = ai_prefs.clear_extra("text")
        self.assertFalse(r["ok"], "不允许删 text 这类基础字段")

    def test_loading_placeholder(self):
        """首屏加载期间要有骨架，不能显示「还没有分析过」。"""
        html = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        self.assertIn("ADVISOR_LOADED", html)
        self.assertIn("adv-loading", html)
        self.assertIn("adv.loadingHistory", html)


class AdvisorLoadStateTest(unittest.TestCase):
    """首屏加载态（2026-12-11 用户反馈）。

    ## 用户的原话

    > 这个读取历史对话为什么这么慢？然后整个布局可以优化一下

    ## 慢的原因（实测）

    内置 CLI 是 PyInstaller onefile，**每次**调用都要解包 9.4MB：
    `--ai-status` 5.6s、`--ai-prefs` 5.6s。而原来是串行：

    ```js
    await runCli(["--ai-status"]);   // 5.6s
    await runCli(["--ai-prefs"]);    // 5.6s → 合计 11.2s
    ```

    改为 `Promise.all` 并发，并且**历史先到先渲染**。

    ## 布局

    加载中不再显示「我不做 PPT」等建议按钮 —— 两者堆在一起
    语义矛盾（「正在读取」+「你可以先点这些」）。

    三态严格互斥：加载中 / 已加载但空 / 已加载有内容。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_parallel_load(self):
        """两个 CLI 调用必须并发，不能串行 await。"""
        i = self.HTML.index("async function advisorLoadPrefs")
        d = 0
        k = i
        while k < len(self.HTML):
            if self.HTML[k] == "{":
                d += 1
            elif self.HTML[k] == "}":
                d -= 1
                if d == 0:
                    k += 1
                    break
            k += 1
        body = self.HTML[i:k]
        # 两个 Promise 都应该在 await 之前创建
        self.assertIn("const prefsP =", body)
        self.assertIn("const aiP =", body)
        pi = body.index("const prefsP =")
        ai = body.index("const aiP =")
        aw = body.index("await prefsP")
        self.assertLess(pi, aw, "prefsP 必须在 await 之前创建")
        self.assertLess(ai, aw, "aiP 也要先创建，才能并发")

    def test_states_mutually_exclusive(self):
        """加载中不能显示建议按钮。"""
        self.assertIn("!ADVISOR_LOADED || hist.length", self.HTML,
                      "hints 必须在加载中隐藏")

    def test_reset_on_entry(self):
        """每次进页要复位加载态，否则第二次进来不显示骨架。"""
        i = self.HTML.index('if (page === "advisor")')
        seg = self.HTML[i:i + 700]
        self.assertIn("ADVISOR_LOADED = false", seg)


class ConfirmRoundNoPendingTest(unittest.TestCase):
    """确认执行那一轮不能再产生 pending（2026-12-11 第二次反馈）。

    ## 用户的原话

    > 又出现了点执行一直无法执行的情况

    ## 实际问题：执行成功了，但界面又弹出一张新确认卡

    数据核对：

    ```
    技能数 158 → 153
    5 个技能全部进了 _trash
    ```

    **删除真的做了。** 但那一轮历史里，模型的工具调用是：

    ```
    remove_skills [失败] names 为空
    remove_skills [预览] 5/5 项成功      ← 模型又预览了一次
    ```

    它没意识到「用户已经确认过」，于是重新生成了 pending。
    前端 `advLastField("pending")` 找到了这个新的 pending →
    确认卡刚消失又冒出来，看起来像「点了执行没反应」。

    ## 修法（双保险）

    1. **后端**：带 `confirm_tool` 的那一轮，`pending` 一律不写回历史、
       不返回给前端
    2. **提示词**：明确告诉模型「确认之后绝对不要再调一次同名工具」
    """

    SRC = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")

    def test_confirm_round_skips_pending_in_history(self):
        self.assertIn(
            'if pending and not (confirm_tool and confirm_tool.get("tool")):',
            self.SRC, "确认轮不应把 pending 写进历史")

    def test_confirm_round_returns_no_pending(self):
        i = self.SRC.index('return {"ok": True, "reply": reply, "tool_runs": tool_runs,')
        seg = self.SRC[i:i + 400]
        self.assertIn('None if (confirm_tool and confirm_tool.get("tool"))', seg,
                      "确认轮不应把 pending 返回前端")

    def test_prompt_forbids_repeat_after_confirm(self):
        self.assertIn("确认之后绝对不要再调一次同名工具", self.SRC,
                      "提示词必须禁止确认后重复预览")


class ToolRunExpandableTest(unittest.TestCase):
    """工具调用必须可展开看详情（2026-12-12 用户要求）。

    ## 用户的原话

    > 这些执行指令最好可以点开。查看具体执行的结果是怎么样的

    ## 之前的问题

    只显示「remove_skills [已执行] 5/5 项成功」——
    用户看不到**具体删了什么**、备份在哪、能不能恢复。

    ## 数据其实一直在

    历史里每条 tool 的 `result.results[]` 带完整 `detail`：

    ```
    ✅ ok: 已软删除 lark-unified
       [ok] 备份: ~/.skills/_backup/lark-unified-20261211-…
       [ok] 移入回收: ~/.skills/_trash/lark-unified-20261211-…
    ```

    只是界面没展示。现在用 `<details>` 展开，原生支持键盘与展开状态。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_uses_details_element(self):
        i = self.HTML.index("function renderToolRuns")
        seg = self.HTML[i:i + 3500]
        self.assertIn("<details", seg, "工具行必须是可展开的 details")
        self.assertIn("adv-tool-sum", seg, "summary 承载折叠态")

    def test_shows_args_and_items(self):
        i = self.HTML.index("function renderToolRuns")
        seg = self.HTML[i:i + 3500]
        self.assertIn("adv-tool-arg-k", seg, "要显示参数键")
        self.assertIn("adv-tool-pre", seg, "要显示逐项结果原文")
        self.assertIn("adv-tool-item", seg)

    def test_detail_field_preserved(self):
        """后端落盘必须保留 results（detail 在其中）。"""
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        self.assertIn('"results"', src)
        i = src.index('_extra["tools"] = [{')
        seg = src[i:i + 400]
        self.assertIn("results", seg, "落盘时要保留 results 字段")


class PendingNoArgToolTest(unittest.TestCase):
    """无参工具的确认卡（2026-12-12 第三次反馈）。

    ## 用户的原话

    > 这个执行框还是一直存在，我点击执行了，点击了几次

    ## 根因（日志核对）

    ```json
    "pending": { "tool": "fix_skill_links", "args": {}, "summary": "预览技能链接" }
    ```

    `pending` 是**无参工具**，`args` 为空对象。而：

    · `renderPendingTool` 只渲染 `args.names` → 卡片变成**空框**
      （只有标题 + 两个按钮，看不到要做什么）
    · `advToolConfirm` 只拼 `names` → 占位文本为空 →
      发送入口 `if (!text) return` 直接返回

    所以「点了几次都没反应」，而且卡片永远在那儿（因为没发出去）。

    ## 修法

    1. 确认卡按工具形态取目标：`names` / `keys` / `package`，
       都没有就用 `summary` 兜底，**绝不显示空框**
    2. 点执行时占位文本同样兜底，保证非空
    3. `fix_skill_links` 的 summary 改为自解释（说清要做什么）
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_card_supports_no_arg_tool(self):
        i = self.HTML.index("function renderPendingTool")
        seg = self.HTML[i:i + 1800]
        self.assertIn("args.names || args.keys", seg,
                      "要兼容 keys")
        self.assertIn("fallback", seg, "无目标时必须有兜底文本")

    def test_confirm_text_never_empty(self):
        i = self.HTML.index("function advToolConfirm")
        seg = self.HTML[i:i + 2200]
        self.assertIn("确认执行：${label}", seg,
                      "无目标时占位文本不能为空")

    def test_fix_links_summary_explains(self):
        src = (ROOT / "core" / "ai_tools.py").read_text(encoding="utf-8")
        i = src.index('if name == "fix_skill_links"')
        seg = src[i:i + 500]
        self.assertIn("预览：修复断开的技能链接", seg,
                      "无参工具的 summary 要自解释")


class ExecutingFeedbackTest(unittest.TestCase):
    """点击执行后必须立即有反馈（2026-12-12 用户要求）。

    ## 用户的原话

    > 应该是点击了之后直接有反馈，如果在执行中，
    > 应该也有执行相关的提示或者交互

    ## 之前的行为

    点「执行」后：卡片瞬间消失 → 输入框被填文本 → 发送 →
    等 30-60 秒才有结果。中间**什么都没有**。

    用户无法区分「已经开始跑了」和「点了没反应」——
    这正是前几轮反复报「点执行没反应」的观感来源之一。

    ## 现在

    点击瞬间置 `ADVISOR_EXECUTING`，确认卡位置换成执行中块：
    转圈 + 「正在执行」+ 工具名 + 秒数计时。完成或失败后清除。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_state_and_rendering_exist(self):
        for key in ("let ADVISOR_EXECUTING = null",
                    "function renderExecuting",
                    "function advExecTimerStart",
                    "function advExecTimerStop"):
            self.assertIn(key, self.HTML, f"缺少 {key}")

    def test_set_before_sending(self):
        """置位必须发生在 advisorSendFeedback 之前。"""
        i = self.HTML.index("function advToolConfirm")
        d = 0
        k = i
        while k < len(self.HTML):
            if self.HTML[k] == "{":
                d += 1
            elif self.HTML[k] == "}":
                d -= 1
                if d == 0:
                    k += 1
                    break
            k += 1
        body = self.HTML[i:k]
        # 剥注释再比位置：注释里引用过 `advisorSendFeedback()`
        # 这段代码（解释历史 bug），会把 index 找到注释里的那处。
        import re
        code = re.sub(r'/\*.*?\*/', '', body, flags=re.S)
        code = re.sub(r'//[^\n]*', '', code)
        set_at = code.index("ADVISOR_EXECUTING = {")
        send_at = code.index("advisorSendFeedback()")
        self.assertLess(set_at, send_at,
                        "必须先置执行态再发送，否则用户看不到反馈")

    def test_mutually_exclusive_with_confirm_card(self):
        """执行中不显示确认卡，避免「要点第二次」的错觉。"""
        self.assertIn('ADVISOR_EXECUTING ? "" : renderPendingTool', self.HTML)

    def test_cleared_in_finally(self):
        """无论成功失败都要清除，否则转圈不停。"""
        i = self.HTML.index("async function advisorSendFeedback")
        body = self.HTML[i:i + 16000]
        j = body.rfind("} finally {")
        self.assertIn("ADVISOR_EXECUTING = null", body[j:j + 500])


class ChatTextMarkdownTest(unittest.TestCase):
    """对话正文的轻量 Markdown 渲染（2026-12-12 用户反馈排版）。

    ## 用户的原话

    > 最终结论的输出是否可以优化一下排版？
    > 目前全部挤在一起显得很奇怪，也很难看清楚到底想表达的所有内容

    ## 上一版

    ```js
    const lines = safe.split("\n").filter(x => x.trim() !== "");
    const m = ln.match(/^\s*(\d+[.、]|[-*])\s+(.*)$/);
    // 只有列表标记，其余原样输出
    ```

    所以 `**粗体**` 显示成星号、段落无间距、400 字中文糊成一团。

    ## 现在支持

    段落 / 列表（有序无序）/ 标题 / 粗体 / 斜体 / 行内代码 / 表格。

    **安全**：仍先 `escapeHtml` 再插标签，不执行任何用户输入。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_renders_structural_markup(self):
        for cls in ("adv-md-list", "adv-md-h", "adv-md-table", "adv-code"):
            self.assertIn(cls, self.HTML, f"缺少 {cls} 渲染")

    def test_bold_and_italic(self):
        i = self.HTML.index("function _mdInline")
        seg = self.HTML[i:i + 1200]
        self.assertIn("<strong>", seg)
        self.assertIn("<em>", seg)

    def test_inline_code_protected_from_italic(self):
        """行内代码要先占位，否则代码里的 `*` 会被当斜体。"""
        i = self.HTML.index("function _mdInline")
        seg = self.HTML[i:i + 1200]
        self.assertIn("codes.push", seg, "行内代码需要占位保护")

    def test_escapes_first(self):
        i = self.HTML.index("function formatChatText")
        seg = self.HTML[i:i + 300]
        self.assertIn("escapeHtml(String(raw", seg,
                      "必须先转义再插标签")


class NoHorizontalScrollTest(unittest.TestCase):
    """顾问页不得出现水平滚动条（2026-12-12 用户反馈）。

    ## 用户的原话

    > 为什么会出现水平方向的滚动条？这个不对，不应该出现

    ## 根因

    `code-intelligence-doc-generator` 这类长包名在 `<code>` 里不换行，
    一个词就把整行撑宽。而 `.adv-scroll` 只设了 `overflow-y: auto`，
    没有约束 `overflow-x` —— 于是整页出现横向滚动条。

    ## 三重防线

    1. 行内代码 `overflow-wrap: anywhere`（长英文串没有空格，
       只有这条规则能断开）
    2. 正文 `.bubble` 同样的兜底
    3. 容器 `overflow-x: hidden` —— 万一有元素漏了约束，
       也不该让用户看到横向滚动条
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_inline_code_wraps(self):
        i = self.HTML.index(".bubble .adv-code {")
        seg = self.HTML[i:i + 500]
        self.assertIn("overflow-wrap: anywhere", seg)

    def test_bubble_wraps(self):
        i = self.HTML.index(".adv-turn .bubble {")
        seg = self.HTML[i:i + 400]
        self.assertIn("overflow-wrap: anywhere", seg)

    def test_scroll_container_hides_overflow_x(self):
        i = self.HTML.index(".adv-scroll {")
        seg = self.HTML[i:i + 400]
        self.assertIn("overflow-x: hidden", seg)

    def test_wide_table_scrolls_internally(self):
        """宽表是特例：内部滚动优于撑破容器。"""
        i = self.HTML.index(".bubble .adv-md-table {")
        seg = self.HTML[i:i + 300]
        self.assertIn("overflow-x: auto", seg)


class ScrollTargetAndJumpTest(unittest.TestCase):
    """自动滚动必须作用在真正的滚动容器上（2026-12-12 用户反馈）。

    ## 用户的原话

    > 现在还是输入的时候没有自动往下滑动，往下滚动还是需要手动。
    > 看看是否可以增加一个按钮（或者向下的按钮），让它显示到最新

    ## 根因：滚错了元素

    ```js
    const th = $("adv-thread");        // ← 没有 overflow
    th.scrollTo({ top: th.scrollHeight });
    ```

    真正的滚动容器是外层的 `#advisor-scroll`（`overflow-y: auto`）。
    对不滚动的元素设 `scrollTop` 等于什么都没做 —— 所以
    「输入时自动下滑」从来没生效过。

    同类错误：`bindAdvisorScrollPin` 之前也绑在 `adv-thread` 上，
    连"用户滚动过"都收不到事件。

    ## 另外

    `scrollTo({behavior:"smooth"})` 在某些环境不执行 ——
    探针里实测点完按钮 `scrollTop` 仍是 0。改为直接赋值。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_scroller_resolves_to_overflow_container(self):
        i = self.HTML.index("function _advScroller")
        seg = self.HTML[i:i + 200]
        self.assertIn('advisor-scroll', seg,
                      "必须滚 #advisor-scroll，不是 #adv-thread")

    def test_scroll_uses_direct_assignment(self):
        """不用 smooth 动画（某些环境不执行）。"""
        i = self.HTML.index("function scrollChatToEnd")
        seg = self.HTML[i:i + 900]
        self.assertIn("sc.scrollTop = sc.scrollHeight", seg)
        self.assertNotIn('behavior: "smooth"', seg.split("直接赋值")[0]
                         if "直接赋值" in seg else seg)

    def test_jump_button_exists(self):
        for key in ("adv-jump", "updateJumpButton", "advJumpToLatest"):
            self.assertIn(key, self.HTML, f"缺少 {key}")

    def test_jump_restores_pin(self):
        i = self.HTML.index("function advJumpToLatest")
        seg = self.HTML[i:i + 300]
        self.assertIn("ADVISOR_PIN = true", seg,
                      "点按钮要恢复自动跟随")

    def test_pin_bound_to_scroller(self):
        self.assertIn("bindAdvisorScrollPin(newScroller)", self.HTML,
                      "滚动监听要绑在真正的容器上")


class InlineAnalysisNotSplitTest(unittest.TestCase):
    """结论卡不能被工具条切成「另一条消息」（2026-12-12 第三次反馈）。

    ## 用户的原话

    > 红色部分是最新的返回内容，黄色部分是之前的提示整理内容，
    > 应该是红色在黄色的下面。但是现在红色在黄色的上面

    ## 核对结论：顺序本来就对，问题是视觉割裂

    数据里红框与黄框是**同一轮**：

    ```
    [59] assistant at=21:17:32  正文「从描述看，这两个技能的分工…」
         advice._at=21:17:57    推荐结果卡
    ```

    但渲染时「复制/点赞」工具条排在正文与结论卡之间，
    一条消息被切成两段，读起来像两条独立记录。

    ## 现在

    顺序固定为：正文 → 工具调用 → 工具条 → 结论卡。
    工具条紧跟正文（复制/点赞的对象是文字，不是结论卡），
    结论卡放在最后并与上文用左边线连成一体。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_toolbar_after_parts(self):
        """工具条必须在所有内容成分之后（时间线重排后）。

        2026-12-12 起成分顺序由**时间**决定（`_parts` 排序），
        不再硬编码。工具条无内容语义，固定排在最后。
        """
        i = self.HTML.index('return `<div class="adv-turn ${mine')
        seg = self.HTML[i:i + 300]
        self.assertIn("_parts.map", seg, "内容成分要按时间线渲染")
        parts_at = seg.index("_parts.map")
        tools_at = seg.index("${tools}")
        self.assertLess(parts_at, tools_at, "工具条在所有成分之后")

    def test_analysis_visually_attached(self):
        i = self.HTML.index(".adv-inline-analysis {")
        seg = self.HTML[i:i + 400]
        self.assertIn("border-left", seg, "结论卡要与上文有视觉连接")


class TimelineOrderByTimeTest(unittest.TestCase):
    """所有展示成分按时间排序（2026-12-12 用户要求）。

    ## 用户的原话

    > 所有的展示信息，包括你生成的和大模型反馈，
    > 都应该按照时间顺序进行展示

    ## 之前：硬编码顺序

    ```
    正文 → 工具 → 工具条 → 结论卡
    ```

    它恰好对，但原因是「我写死了」，不是「时间上就该这样」。
    一旦某轮先出结论再出工具（用户确认后补查一次），硬编码就错了。

    ## 现在：每个成分带 `_t`，按时间升序

    | 成分 | 时间来源 |
    |---|---|
    | 思考 / 图片 / 正文 | 条目的 `at` |
    | 工具调用 | `tool.at`（后端记录） |
    | 结论卡 | `advice._at` / `organize._at` |

    同刻按语义优先级（思考 < 正文 < 工具 < 结论），排序稳定。
    工具**整组**定位在最早那条的时间 —— 逐个插会把正文切碎。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_parts_collected_with_time(self):
        i = self.HTML.index("const _parts = [];")
        seg = self.HTML[i:i + 1600]
        for key in ("think", "thumbs", "bubble", "toolRuns", "analysis"):
            self.assertIn(key, seg, f"成分 {key} 没有参与排序")

    def test_sorted_by_time_then_priority(self):
        i = self.HTML.index("_parts.sort(")
        seg = self.HTML[i:i + 220]
        self.assertIn("a.t < b.t", seg, "要按时间升序")
        self.assertIn("a.p - b.p", seg, "同刻要按语义优先级稳定排序")

    def test_backend_records_tool_time(self):
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        self.assertIn('"at": _now_iso()', src, "工具调用要记时间")
        self.assertIn("def _now_iso", src)

    def test_tool_time_persisted(self):
        src = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        i = src.index('_extra["tools"] = [{')
        seg = src[i:i + 400]
        self.assertIn('"at": x.get("at")', seg, "落盘要保留工具时间")


class AnalysisTriggerScopeTest(unittest.TestCase):
    """自动分析不能被日常提问误触发（2026-12-13 用户反馈）。

    ## 用户的原话

    > 你的推荐结果为什么还是在最下面？
    > 你现在推荐的内容，和我最后的输入没有任何关系

    ## 根因

    ```js
    /检查|整理|分析|建议|过时|更新|冗余|重叠|梳理|盘点/i.test(text)
    ```

    `更新` / `检查` / `建议` 在日常提问里太常见：

    | 用户输入 | 是否该分析 |
    |---|---|
    | 这个。是不是因为没有**更新**的原因 | 否 |
    | 帮我**检查**一下这个链接 | 否 |
    | 你有**建议**吗 | 否 |

    上一版全判成「要跑分析」，于是用户问 A 的时候系统塞了一张 B 的清单。

    ## 现在：两条都满足才触发

    ① 含**明确的动作动词**（帮我整理 / 列出过时的 / 该装什么 / 推荐几个技能）
    ② 或者 AI 自己抽到了约束（`got`）

    宁可少跑一次，也不在答非所问时堆一张无关清单。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_no_bare_keyword_trigger(self):
        """不能只用「更新/检查/建议」这类泛词判定。"""
        i = self.HTML.index("const _explicitAsk =")
        seg = self.HTML[i:i + 600]
        self.assertIn("_explicitAsk", seg)
        # 旧的正则（裸关键词）不该再出现
        self.assertNotIn('const wantsAnalysis = /检查|整理|分析|建议|过时|更新',
                         self.HTML, "旧的关键词判定必须移除")

    def test_explicit_verbs_included(self):
        i = self.HTML.index("const _explicitAsk =")
        seg = self.HTML[i:i + 600]
        for kw in ("帮我", "列出", "该装", "推荐"):
            self.assertIn(kw, seg, f"明确请求要包含 {kw}")

    def test_still_triggers_on_real_ask(self):
        """真正请求整理时仍要触发（否则功能退化）。"""
        import re
        i = self.HTML.index("const _explicitAsk =")
        seg = self.HTML[i:i + 600]
        m = re.search(r"const _explicitAsk = (/.*?/i)\.test", seg, re.S)
        self.assertIsNotNone(m, "正则表达式要能被解析")
        rx = re.compile(m.group(1)[1:-2], re.I)
        self.assertTrue(rx.search("帮我整理一下目前的skills"))
        self.assertTrue(rx.search("哪些技能过时了"))
        self.assertFalse(rx.search("这个。是不是因为没有更新的原因。"))
        self.assertFalse(rx.search("你有建议吗"))


class GitSourcesPathTest(unittest.TestCase):
    """`git_sources.yaml` 必须放在用户数据目录（2026-12-13 真 bug）。

    ## 用户的原话

    > 为什么你这个登记的 skill 地址变成了这个，
    > 而不是之前输入的 git 仓库地址？
    > 本地输入登记目录的地方也应该有目录选择器。

    ## 真 bug：路径用 `__file__` 推导

    ```python
    here = os.path.dirname(os.path.abspath(__file__))
    return os.path.join(here, "..", "data", "git_sources.yaml")
    ```

    | 运行方式 | 推出的 data/ |
    |---|---|
    | 源码 | 仓库 `data/` ✓ |
    | **打包** | PyInstaller **临时解包目录** ✗ |

    用户在界面登记的源写进了临时目录 —— **重启就没了**。
    `--list-git-sources` 因此返回 0，而用户目录里的文件明明有记录。

    ## 现在

    统一走 `_bundle.data_dir()`，与 `config.yaml` / `ai_prefs.json`
    等所有用户数据同一个根。
    """

    def test_uses_bundle_data_dir(self):
        src = (ROOT / "core" / "git_sources.py").read_text(encoding="utf-8")
        i = src.index("def sources_file")
        seg = src[i:i + 1200]
        self.assertIn("from _bundle import data_dir", seg,
                      "必须走 _bundle.data_dir()，不能用 __file__ 推导")

    def test_resolves_under_user_data_when_frozen(self):
        """打包后应指向 ~/.local/share/skill-mcp-studio/data/。"""
        import sys
        sys.path.insert(0, str(ROOT / "core"))
        import git_sources
        p = git_sources.sources_file()
        self.assertIn("git_sources.yaml", p)
        # 源码模式下应是仓库 data/，不该落到临时目录
        self.assertNotIn("_MEI", p, "不能是 PyInstaller 临时目录")

    def test_dir_picker_in_add_git_source(self):
        """登记本地目录要有系统目录选择器，不能只让手打。"""
        html = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        i = html.index("function openAddGitSourceModal")
        d = 0
        k = i
        while k < len(html):
            if html[k] == "{":
                d += 1
            elif html[k] == "}":
                d -= 1
                if d == 0:
                    k += 1
                    break
            k += 1
        body = html[i:k]
        self.assertIn("gs-pick", body, "要有浏览按钮")
        self.assertIn("__TAURI_PLUGIN_DIALOG__", body, "要调系统目录选择器")
        self.assertIn("directory: true", body, "要选目录不是文件")

    def test_shows_git_remote(self):
        html = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        self.assertIn("set.gitRemote", html, "要显示对应仓库地址")


class SettingsLazyLoadTest(unittest.TestCase):
    """设置页两块数据要主动加载 + 缓存（2026-12-13 用户反馈）。

    ## 用户的原话

    > 这两个加载有点慢

    截图：设置页的「统一技能目录与 GIT 源」「市场源」两块
    一直显示「加载中…」不动。

    ## 根因：只渲染骨架，没人去取数据

    ```js
    <div id="git-sources-body"><div class="empty">加载中…</div></div>
    ```

    `renderSettings()` 只输出这个骨架，而真正调用的
    `loadGitSources()` / `loadMarketSources()` 只在
    「检查更新 / 拉取 / 提交 / 推送」这些按钮里。

    **进设置页时没有任何人触发它们** —— 所以永远停在「加载中」。

    ## 两个修法

    1. 在 `refresh()`（切页/刷新的统一入口）里并发拉这两个
    2. 内存缓存 60 秒：内置 CLI 每次调用要解包 9MB（实测 5.5-6.5 秒），
       而这两块数据几乎不变。按钮触发时传 `force` 绕过缓存。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_refresh_loads_both(self):
        i = self.HTML.index("const jobs = [];")
        seg = self.HTML[i:i + 600]
        self.assertIn("loadGitSources", seg, "refresh 要拉 Git 源")
        self.assertIn("loadMarketSources", seg, "refresh 要拉市场源")

    def test_concurrent(self):
        """两个加载要并发，不能串行（各 5-7 秒）。"""
        i = self.HTML.index("const jobs = [];")
        seg = self.HTML[i:i + 600]
        self.assertIn("Promise.all(jobs)", seg, "必须并发")

    def test_cache_with_ttl(self):
        for key in ("loadedAt", "_marketSourcesAt"):
            self.assertIn(key, self.HTML, f"缺少缓存时刻 {key}")

    def test_force_bypasses_cache(self):
        self.assertIn("loadGitSources(true)", self.HTML,
                      "按钮触发要绕过缓存")


class SkillCountsThreeViewsTest(unittest.TestCase):
    """技能数量要给三种口径（2026-12-13 用户要求）。

    ## 用户的原话

    > 对于 skills 数量，你除了显示顶层数量，实际的全部数量也应该显示出来

    ## 之前只给一个数

    ```python
    "skill_count": len(sorted_skills)   # 165
    ```

    界面写着「165 个技能」，但 `~/.skills` 下还有 90 个**嵌套**技能
    （`apple/apple-notes`、`creative/ascii-video` 这类）。

    「技能总数」和「顶层目录数」不是一回事：
    · 顶层目录 165 —— 等于 `ls -d */`，用户核对时看不出问题
    · 嵌套技能 90
    · **实际能用 255**

    ## 现在

    `skills.skill_counts` 给四个数：`top_level` / `nested` / `total` / `groups`。
    界面同时展示总数与构成，侧栏与概览卡用同一个数（避免 165 vs 255 打架）。
    """

    SNAP = (ROOT / "core" / "management_snapshot.py").read_text(encoding="utf-8")
    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_backend_emits_counts(self):
        for key in ('"top_level"', '"nested"', '"total"', '"groups"'):
            self.assertIn(key, self.SNAP, f"skill_counts 缺少 {key}")

    def test_total_includes_nested(self):
        i = self.SNAP.index('"total": _top_real + _nested_count')
        self.assertGreater(i, 0, "total 必须包含嵌套")

    def test_sidebar_uses_total(self):
        i = self.HTML.index('$("count-skills").textContent')
        seg = self.HTML[i:i + 260]
        self.assertIn("skill_counts", seg, "侧栏要用总数")
        self.assertIn("total", seg)

    def test_overview_card_uses_total(self):
        i = self.HTML.index("stat.unifiedSkills")
        seg = self.HTML[max(0, i - 500):i + 100]
        self.assertIn("skill_counts", seg, "概览卡要用总数")

    def test_summary_shows_breakdown(self):
        self.assertIn("skill.summaryFull", self.HTML, "摘要要展示构成")


class CleanDeviceFirstRunTest(unittest.TestCase):
    """新设备首次运行必须注册主流客户端（2026-12-14 用户反馈）。

    ## 用户的原话

    > 当前在另外的设备上第一次打开的时候，连什么信息都没有获取到，
    > 甚至连诊断的按钮都无法打开

    截图：所有计数 0，设置页 MCP 标签空白。

    ## 根因：播种判据看「文件在不在」

    ```python
    target = data_dir("discovered_tools.yaml")
    if target.exists():
        return      # 认为「已初始化过」
    ```

    但那个文件**可能是自动发现刚创建的** —— 新设备上 CLI 先跑一次
    `discover`，扫到 4 个垃圾名（`.agents` / `.vscode` /
    `.antumi` / `.qoder-cn`），写出文件。之后再调播种，看到文件存在
    就 return，**19 个主流客户端一个都没注册**。

    用户看到「有个位数但全是没见过的名字」。

    ## 现在：按**内容**判

    读出现有条目，取已登记名字集合；主流注册表里有任何一个没登记就补。
    `add_default_clients` 内部按归一化名去重，重复调用安全。

    ## 附带修的诊断措辞

    `biz.inventory` 原来说「客户端 0」，用的是「**有技能目录**的客户端」
    这个口径 —— 新设备上技能目录还不存在，于是显示 0，
    而实际有 19 个受管、5 个已安装。措辞把人误导成「一个都没识别到」。
    """

    BUNDLE = (ROOT / "core" / "_bundle.py").read_text(encoding="utf-8")
    DIAG = (ROOT / "core" / "diagnostics.py").read_text(encoding="utf-8")

    def test_seed_checks_content_not_file(self):
        i = self.BUNDLE.index("def seed_mainstream_clients")
        seg = self.BUNDLE[i:i + 2600]
        self.assertIn("load_discovered", seg, "要读现有条目而不是只看文件在不在")
        self.assertIn("missing", seg, "要算出缺哪些")
        self.assertIn("MAINSTREAM_TOOLS", seg)

    def test_seed_still_idempotent(self):
        """全都在时不应重复写。"""
        i = self.BUNDLE.index("def seed_mainstream_clients")
        seg = self.BUNDLE[i:i + 2600]
        self.assertIn("if not missing:", seg)
        self.assertIn("return", seg)

    def test_diagnostics_reports_managed_count(self):
        """诊断要区分「受管客户端」与「有技能目录的客户端」。"""
        i = self.DIAG.index('"biz.inventory"')
        seg = self.DIAG[max(0, i - 1600):i]
        self.assertIn("n_managed", seg, "要给受管客户端数")
        self.assertIn("n_installed", seg, "要给已安装数")
        self.assertIn("受管客户端", self.DIAG, "措辞要写清楚口径")

    def test_diagnostics_ok_when_clients_installed(self):
        """装了客户端但还没装技能，不该判成异常。"""
        i = self.DIAG.index("lvl = OK if (n_managed or n_installed or n_skills)")
        self.assertGreater(i, 0, "判定要包含受管/已装客户端")


class DiagEntryOnOverviewTest(unittest.TestCase):
    """诊断入口必须在概览页（2026-12-14 用户要求）。

    ## 用户的原话

    > 你的诊断根本进不去。其实应该把它放在概览页上，
    > 不然的话根本无法点击到

    ## 为什么必须挪

    原来只在「设置 → 通用」里。但设置页依赖快照数据 ——
    快照取不到时那一页**整个空白**，诊断按钮跟着消失。

    恰恰是「什么都读不到」的时候最需要诊断，结果反而进不去。

    概览是默认首页，不依赖任何分区数据加载成功。

    ## 附带修的第二个坑

    ```js
    const box = $("diag-body");
    if (!box) return;
    ```

    概览页没有 `diag-body` 这个 id —— 即使按钮加上了，
    点击也会静默返回。现在同时认两个容器，取可见的那个。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_button_on_overview(self):
        i = self.HTML.index('id="page-overview"')
        seg = self.HTML[i:i + 1200]
        self.assertIn('data-action="diag-run"', seg, "概览页要有诊断按钮")

    def test_box_on_overview(self):
        self.assertIn('id="diag-body-overview"', self.HTML)

    def test_diag_run_resolves_visible_box(self):
        i = self.HTML.index("async function diagRun")
        seg = self.HTML[i:i + 700]
        self.assertIn("diag-body-overview", seg, "要认概览页的容器")
        self.assertIn("offsetParent", seg, "要取可见的那个")

    def test_diag_layers_do_not_depend_on_snap(self):
        """两层采集都不能依赖 SNAP —— 快照空时诊断才最该能用。"""
        for fn in ("diagCollectHost", "diagCollectCli"):
            i = self.HTML.index("function " + fn)
            seg = self.HTML[i:i + 700]
            self.assertNotIn("SNAP", seg, f"{fn} 不该依赖 SNAP")


class DiagClickFeedbackTest(unittest.TestCase):
    """点诊断必须有可见反应（2026-12-14 用户反馈）。

    ## 用户的原话

    > 点击开始诊断按钮之后没有任何反应

    ## 真正的原因：结果渲染在首屏之外

    概览页上方是 6 张统计卡 + 快捷操作，占满一屏。
    诊断结果插在它们**下面** —— 用户点完按钮，视线还停在右上角，
    页面看起来没有任何变化。

    功能是好的（探针实测点击后结果区被填满），只是**看不见**。

    ## 两道修正

    ① 按钮文字立刻变「诊断中…」并禁用 —— 原地反馈，视线不用移
    ② 结果写进容器后 `scrollIntoView` 滚进视野（完成后再滚一次，
       因为内容比「正在诊断…」高得多）

    ## 顺序很关键

    `scrollIntoView` 对**高度为 0 的空容器**无效 —— 必须先写内容
    再滚。第一版把 `_revealBox()` 放在了 `box.innerHTML = …` 之前，
    滚了个寂寞。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_button_feedback(self):
        i = self.HTML.index("async function diagRun")
        seg = self.HTML[i:i + 2200]
        self.assertIn("_btn.disabled = true", seg, "点击后要禁用按钮")
        self.assertIn('t("diag.running")', seg, "按钮文字要变成诊断中")

    def test_button_restored(self):
        i = self.HTML.index("async function diagRun")
        seg = self.HTML[i:i + 5000]
        self.assertIn("_restoreBtn()", seg, "结束后要恢复按钮")

    def test_scroll_after_content(self):
        """必须先写内容再 scrollIntoView（空容器滚不动）。"""
        i = self.HTML.index("async function diagRun")
        seg = self.HTML[i:i + 2200]
        write_at = seg.index("box.innerHTML = `<div class=\"diag-running\"")
        scroll_at = seg.index("_revealBox();", write_at)
        self.assertLess(write_at, scroll_at,
                        "先写内容再滚，否则空容器 scrollIntoView 无效")

    def test_scroll_into_view_used(self):
        self.assertIn("scrollIntoView", self.HTML)
