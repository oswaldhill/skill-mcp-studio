"""模型规格表（2026-12-08 用户要求「按标准设置，而不是自己拍数字」）。

## 用户的原话

> 你在获取这个模型时，需要获取到该模型通用的默认信息
> （包括上下文输入输出的 token 限制等），然后按照标准进行设置

## 实测：端点不提供这些信息

OpenAI 兼容的 `/models` 只返回四个字段：

```json
{ "id": "deepseek-v4.1-flash-1017", "object": "model",
  "created": 1626777600, "owned_by": "ali" }
```

没有 context_window / max_input / max_output。

## 所以就按业界标准做法：维护规格表

数据来源优先级：厂商官方文档 > 模型卡 > 社区聚合。

## 实测该模型的真实能力

| 输入字符 | 输入 token | 结果 |
|---|---|---|
| 60K | 34338 | 正常 |
| 150K | 85766 | 正常 |
| 300K | 171482 | 正常 |
| 600K | 342910 | 正常 |

官方规格：**1M 上下文 / 384K 最大输出**。
"""

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

import model_specs as M  # noqa: E402


class SpecLookupTest(unittest.TestCase):
    """规格查找。"""

    def test_deepseek_v41_flash_spec(self):
        """当前模型必须是 1M 上下文 / 384K 输出。"""
        s = M.get_spec("deepseek-v4.1-flash-1017")
        self.assertEqual(s.context_window, 1_000_000)
        self.assertEqual(s.max_output, 393_216)
        self.assertIn("官方", s.source,
                      "来源必须标注是厂商官方文档")

    def test_date_suffix_variants(self):
        """带日期后缀的名字也要命中。"""
        for name in ("deepseek-v4.1-flash",
                     "deepseek-v4.1-flash-1017",
                     "deepseek-v4.1-flash-20261201"):
            with self.subTest(name=name):
                s = M.get_spec(name)
                self.assertEqual(s.context_window, 1_000_000,
                                 f"{name} 应命中 v4.1-flash 规格")

    def test_prefix_match(self):
        """未知的变体名按前缀回落。"""
        s = M.get_spec("deepseek-v4.1-flash-some-future-variant")
        self.assertEqual(s.context_window, 1_000_000)

    def test_unknown_model_fallback(self):
        """完全未知的模型用保守默认，不报错。"""
        s = M.get_spec("totally-unknown-model-xyz")
        self.assertEqual(s.context_window, M.UNKNOWN.context_window)
        self.assertEqual(s.max_output, M.UNKNOWN.max_output)

    def test_user_override(self):
        """用户显式覆盖优先于规格表。"""
        s = M.get_spec("deepseek-v4.1-flash-1017",
                       override_ctx=8000, override_out=2000)
        self.assertEqual(s.context_window, 8000)
        self.assertEqual(s.max_output, 2000)
        self.assertIn("配置覆盖", s.source)


class BudgetTest(unittest.TestCase):
    """预算推导。"""

    def test_output_budget_not_greedy(self):
        """输出预算不能按 384K 满额给 —— 那是 8 倍浪费。"""
        s = M.get_spec("deepseek-v4.1-flash-1017")
        budget = s.pick_output_budget()
        self.assertEqual(budget, 16384)
        self.assertLess(budget, s.max_output // 8,
                        "应为 1/8 上限或 16K，取小")

    def test_output_budget_bounded_by_model(self):
        """小模型上输出预算不能超过自身上限。"""
        spec = M.ModelSpec(context_window=8000, max_output=2048)
        self.assertLessEqual(spec.pick_output_budget(), 2048)

    def test_input_budget_ratio(self):
        """输入预算 = 窗口的 60%（留 40% 给输出与系统提示）。"""
        s = M.get_spec("deepseek-v4.1-flash-1017")
        self.assertEqual(s.pick_input_budget(), 600_000)

    def test_char_estimate(self):
        """char 估算按 2 字符/token（中英混排的保守值）。"""
        s = M.get_spec("deepseek-v4.1-flash-1017")
        self.assertEqual(s.estimate_chars(), 1_200_000)


class IntegrationTest(unittest.TestCase):
    """接入点：ai_config 与 ai_advisor 必须用规格而不是硬编码。"""

    CONFIG = (ROOT / "core" / "ai_config.py").read_text(encoding="utf-8")
    ADVISOR = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")

    def test_config_uses_spec(self):
        """max_tokens 的默认值必须来自规格。"""
        self.assertIn("from model_specs import", self.CONFIG)
        self.assertIn("pick_output_budget", self.CONFIG)

    def test_advisor_history_is_dynamic(self):
        """历史预算必须动态计算，不能写死轮数。"""
        self.assertIn("hist_char_budget", self.ADVISOR)
        self.assertNotIn("history or [])[-8:]", self.ADVISOR,
                         "旧的硬编码 8 轮必须去掉")

    def test_advisor_inventory_budget_dynamic(self):
        """技能清单预算必须动态计算。"""
        i = self.ADVISOR.index("TOTAL_BUDGET = max(200,")
        self.assertGreater(i, 0)

    def test_status_exposes_spec(self):
        """设置页要能看到规格（否则用户无法判断是否用满能力）。"""
        self.assertIn('"spec"', self.CONFIG)
        self.assertIn("context_window", self.CONFIG)


class DiscoveryTest(unittest.TestCase):
    """新模型的容量发现（2026-12-08 用户提问：新增模型怎么获取信息）。

    ## 用户的问题

    > 如果我新增了一个模型，它的上下文和最大输出 token 这些信息怎么获取呢？

    ## 实测：四条途径里哪些能用

    | 途径 | 本端点实测 |
    |---|---|
    | `/models` 返回容量字段 | ✗ 只有 id/object/created/owned_by |
    | `/models/{id}` 单查 | ✗ 返回 model_not_found |
    | `max_tokens=1000000` 报错反推 | ✗ 200 OK，不校验 |
    | 900K prompt token 报错反推 | ✗ 200 OK，不校验 |

    ## 所以实现这四级回落

    1. **内置表**（厂商官方文档）
    2. **缓存**（用户之前探测过的）
    3. **模型名推断**（`-128k` / `-1m`）
    4. **主动探测**（递增大输入，显式触发）

    全失败 → `UNKNOWN`（32K / 4K）+ 提示用户手动配置。
    """

    def test_guess_128k(self):
        """名称带 128k 能推断。"""
        s = M.guess_from_name("llama-3.1-128k")
        self.assertIsNotNone(s)
        self.assertEqual(s.context_window, 128_000)

    def test_guess_1m(self):
        """名称带 1m 能推断。"""
        s = M.guess_from_name("qwen-1m")
        self.assertIsNotNone(s)
        self.assertEqual(s.context_window, 1_000_000)

    def test_guess_rejects_version_numbers(self):
        """版本号不能被误认为容量。"""
        for name in ("deepseek-v4.1-flash-1017",   # 1017 不是容量
                     "my-model-v2",                 # v2 不是容量
                     "gpt-4o"):                     # 4o 不是容量
            with self.subTest(name=name):
                self.assertIsNone(M.guess_from_name(name),
                                  f"{name} 不应被推断出容量")

    def test_guess_output_capped(self):
        """推断的输出上限必须封顶 32K（名称说不出输出能力）。"""
        s = M.guess_from_name("qwen-1m")
        self.assertLessEqual(s.max_output, 32_768)

    def test_discover_prefers_builtin(self):
        """内置表优先于名称推断。"""
        s = M.discover("http://x", "k", "deepseek-v4.1-flash-1017")
        self.assertEqual(s.context_window, 1_000_000)
        self.assertIn("官方", s.source)

    def test_discover_falls_back_to_guess(self):
        """表里没有时用名称推断。"""
        s = M.discover("http://x", "k", "unknown-vendor-128k")
        self.assertEqual(s.context_window, 128_000)
        self.assertIn("推断", s.source)

    def test_discover_unknown_last(self):
        """全都没有时返回 UNKNOWN。"""
        s = M.discover("http://x", "k", "totally-secret-model")
        self.assertEqual(s, M.UNKNOWN)

    def test_cache_roundtrip(self):
        """探测结果能存能取。"""
        import tempfile
        from pathlib import Path as P
        old = M._cache_path
        try:
            with tempfile.TemporaryDirectory() as d:
                M._cache_path = lambda: P(d) / "cache.json"
                spec = M.ModelSpec(500_000, 16_000, "test", "")
                M.put_cached("http://e", "m1", spec)
                got = M.get_cached("http://e", "m1")
                self.assertIsNotNone(got)
                self.assertEqual(got.context_window, 500_000)
                # 不同端点不共享缓存
                self.assertIsNone(M.get_cached("http://other", "m1"))
        finally:
            M._cache_path = old

    def test_cache_beats_guess(self):
        """缓存优先于名称推断（用户探测过的比猜的准）。"""
        import tempfile
        from pathlib import Path as P
        old = M._cache_path
        try:
            with tempfile.TemporaryDirectory() as d:
                M._cache_path = lambda: P(d) / "cache.json"
                M.put_cached("http://e", "foo-128k",
                             M.ModelSpec(999_000, 20_000, "探测", ""))
                s = M.discover("http://e", "k", "foo-128k")
                self.assertEqual(s.context_window, 999_000,
                                 "缓存应优先于 128k 的猜测")
        finally:
            M._cache_path = old


class DiscoveryCliTest(unittest.TestCase):
    """CLI 出口。"""

    PARSER = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
    HANDLER = (ROOT / "core" / "cli_handlers_market.py").read_text(encoding="utf-8")

    def test_cli_flags_registered(self):
        """两个出口都要注册。"""
        for flag in ("--ai-model-spec", "--ai-probe-model"):
            with self.subTest(flag=flag):
                self.assertIn(flag, self.PARSER)

    def test_probe_requires_key(self):
        """探测需要 API Key（没有就直接拒绝，不发空请求）。"""
        i = self.HANDLER.index("ai_probe_model")
        seg = self.HANDLER[i:i + 1200]
        self.assertIn("api_key", seg)
        self.assertIn("return 2", seg)

    def test_spec_shows_resolution_source(self):
        """查看出口要告诉用户「规格是怎么来的」。"""
        i = self.HANDLER.index("resolved_by")
        seg = self.HANDLER[i:i + 1500]
        self.assertIn("hint", seg)

    def test_runtime_uses_discover(self):
        """运行时（config / advisor）必须走 discover 而非只看内置表。"""
        cfg = (ROOT / "core" / "ai_config.py").read_text(encoding="utf-8")
        adv = (ROOT / "core" / "ai_advisor.py").read_text(encoding="utf-8")
        self.assertIn("discover", cfg)
        self.assertIn("allow_probe=False", cfg,
                      "默认路径不能探测（烧 token）")
        self.assertIn("discover", adv)
