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
        self.assertIn('adv.rules', self.HTML)
        self.assertIn('d.source === "ai"', self.HTML)

    def test_loading_shows_elapsed_seconds(self):
        """加载态要显示已用秒数（只转圈会让用户以为卡死）。"""
        self.assertIn("adv-elapsed", self.HTML)
        self.assertIn("ADVISOR_TIMER", self.HTML)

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
        self.assertIn(r"/^[\w.-]+\/[\w.-]+@[\w.-]+$/", self.HTML)

    def test_install_does_dry_run_first(self):
        """安装前必须 dry-run 拿真实 argv 给用户看。"""
        i = self.HTML.index("async function advisorInstall")
        seg = self.HTML[i:i + 1400]
        self.assertIn("--dry-run", seg)
        self.assertIn("confirmModal", seg, "必须确认才执行")

    def test_outdated_gets_upgrade_others_locate(self):
        """过时给升级，冗余只给定位（代删不可恢复）。"""
        self.assertIn('a === "adv-upgrade"', self.HTML)
        self.assertIn('a === "adv-locate"', self.HTML)
        # 定位只跳页 + 填搜索框，不得调用删除
        i = self.HTML.index("function advisorLocate")
        seg = self.HTML[i:i + 500]
        self.assertIn("switchPage", seg)
        self.assertNotIn("delete", seg.lower(), "定位不得代删")

    def test_refresh_after_install(self):
        """装完要刷新现状，否则概览技能数还是旧的。"""
        i = self.HTML.index("async function advisorInstall")
        seg = self.HTML[i:i + 2200]
        self.assertIn("advisorLoadInventory", seg)
