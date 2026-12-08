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
