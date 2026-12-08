"""模型规格表：上下文窗口、输入/输出上限。

## 为什么需要这张表

OpenAI 兼容的 `/models` 端点**不返回上下文信息**（实测：只有
`id` / `object` / `created` / `owned_by` 四个字段）。
而对话质量和预算控制都依赖这些数字：

· `max_tokens`（输出上限）设小了 → 推理模型的思考链把配额吃光，正文是空串
· 输入预算不知道 → 只能拍脑袋截断历史，最终让模型「看不到清单」

## 数据来源

按可信度排列，逐条标注：

1. **厂商官方文档**（最高）
   · DeepSeek API Docs · Models & Pricing
   · 阿里云百炼 Model Studio · Context Limits
2. **模型卡 / 开源仓库**
3. **社区聚合**（models.dev）—— 仅在前两者缺失时使用

每个条目都记录 `source`，便于日后核对。

## 怎么用

```python
spec = get_spec("deepseek-v4.1-flash-1017")
spec.context_window    # 1000000
spec.max_output        # 393216
spec.pick_output_budget()   # 返回适合当前用途的输出预算
```

## 未知模型怎么办

返回 `UNKNOWN` 规格（保守值：32K 上下文 / 4K 输出），
并允许 `ai_config.json` 里的 `context_window` / `max_output_tokens`
字段显式覆盖 —— 用户换到表里没有的模型时不至于卡死。
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Dict, Optional


@dataclass(frozen=True)
class ModelSpec:
    """一个模型的容量规格。"""

    context_window: int          # 输入 + 输出的总窗口
    max_output: int              # 单次响应最大 token
    source: str = ""             # 数据出处（便于核对）
    note: str = ""               # 特殊说明

    def pick_output_budget(self, *, for_reasoning: bool = True) -> int:
        """给当前用途挑一个输出预算。

        ## 为什么不直接用 max_output

        1M 上下文 / 384K 输出的模型，如果每次都按 384K 预留，
        账单会很可观（输出 token 是最贵的一档）。
        而且**上下文 = 输入 + 输出**，输出留太多会挤占输入空间。

        ## 规则

        · 推理模型（本项目的默认场景）：思考链实测可达数千 token，
          给 16K 足够；复杂分析（160 技能冗余）实测 reasoning 4830，
          正文 6288 字符 ≈ 3000 token，16K 有余量
        · 非推理用途（短回复、测试）：4K
        · 不超过模型自身上限的 1/8（避免为小任务预留巨额输出）
        """
        want = 16384 if for_reasoning else 4096
        return min(want, max(1024, self.max_output // 8))

    def pick_input_budget(self, *, ratio: float = 0.6) -> int:
        """给输入挑预算（token）。

        默认用窗口的 60%：留 40% 给输出 + 系统提示 + 未来增长。
        1M 窗口 → 600K 输入预算；未知模型 32K → 19K。
        """
        return max(4096, int(self.context_window * ratio))

    def estimate_chars(self, *, ratio: float = 0.6) -> int:
        """输入预算折算成字符数。

        中文约 1.5 字符/token，英文约 4 字符/token。
        代码与中英混排取保守值 2 字符/token。
        """
        return int(self.pick_input_budget(ratio=ratio) * 2)


# 未知模型的保守规格。
# 32K 是绝大多数 OpenAI 兼容端点的安全下界（GPT-3.5 时代的标准值）。
UNKNOWN = ModelSpec(
    context_window=32_000,
    max_output=4_096,
    source="fallback",
    note="未知模型，用保守默认；可在 ai_config.json 里用 "
         "context_window / max_output_tokens 覆盖",
)


def _spec(ctx: int, out: int, source: str, note: str = "") -> ModelSpec:
    return ModelSpec(context_window=ctx, max_output=out, source=source, note=note)


# ── 规格表 ────────────────────────────────────────────────────────────
# 键是**规范化后的小写模型名**（去掉日期后缀前的部分也会尝试匹配）。
_SPECS: Dict[str, ModelSpec] = {
    # DeepSeek · V4.1 系列
    # 官方：1M 上下文 / 384K 输出（含思考模式），思维链上限同为 384K
    # 来源：https://api-docs.deepseek.com/quick_start/pricing/
    #       https://www.alibabacloud.com/help/en/model-studio/deepseek-v4-1-flash
    "deepseek-v4.1-flash": _spec(
        1_000_000, 393_216, "DeepSeek 官方 + 阿里云百炼",
        "1M 上下文 / 384K 输出；思考链上限同为 384K"),
    "deepseek-v4.1-flash-1017": _spec(
        1_000_000, 393_216, "DeepSeek 官方 + 阿里云百炼",
        "1017 快照，规格同 v4.1-flash"),
    "deepseek-v4-pro": _spec(
        1_000_000, 393_216, "DeepSeek 官方",
        "1M 上下文 / 384K 输出"),
    "deepseek-v4-pro-0813": _spec(
        1_000_000, 393_216, "DeepSeek 官方"),
    # DeepSeek · 旧代（v3.x / chat / reasoner）
    "deepseek-chat": _spec(64_000, 8_192, "DeepSeek 官方",
                           "v3 系；64K 上下文"),
    "deepseek-coder": _spec(64_000, 8_192, "DeepSeek 官方"),
    "deepseek-reasoner": _spec(64_000, 64_000, "DeepSeek 官方",
                               "R1 系；输出含思考链，上限 64K"),
    "deepseek-v3": _spec(64_000, 8_192, "DeepSeek 官方"),
    "deepseek-v3.1": _spec(128_000, 8_192, "DeepSeek 官方", "128K 上下文"),
    "deepseek-v3.2": _spec(128_000, 8_192, "DeepSeek 官方", "128K 上下文"),
}


def _normalize(name: str) -> str:
    """规范化模型名，便于宽松匹配。"""
    return str(name or "").strip().lower()


def get_spec(model: str, *, override_ctx: Optional[int] = None,
             override_out: Optional[int] = None) -> ModelSpec:
    """查模型规格。

    匹配顺序：
    1. 精确命中
    2. 去掉日期后缀（`-1017` / `-0813` / `-20260901` 等）后命中
    3. 前缀命中（`deepseek-v4.1-flash-xxx` → `deepseek-v4.1-flash`）
    4. `UNKNOWN`

    最后用 `override_ctx` / `override_out` 覆盖（用户在配置里显式指定时）。
    """
    key = _normalize(model)

    spec: Optional[ModelSpec] = _SPECS.get(key)

    if spec is None:
        # 去掉尾部日期式后缀再试
        trimmed = re.sub(r"-(\d{4}|\d{6}|\d{8})$", "", key)
        spec = _SPECS.get(trimmed)

    if spec is None:
        # 前缀命中：取表里最长的、是 key 前缀的条目
        cands = [k for k in _SPECS if key.startswith(k)]
        if cands:
            spec = _SPECS[max(cands, key=len)]

    if spec is None:
        spec = UNKNOWN

    # 用户显式覆盖优先
    if override_ctx or override_out:
        spec = ModelSpec(
            context_window=int(override_ctx or spec.context_window),
            max_output=int(override_out or spec.max_output),
            source=(spec.source + " + 配置覆盖") if spec.source else "配置覆盖",
            note=spec.note,
        )
    return spec


def describe(model: str, *, override_ctx: Optional[int] = None,
             override_out: Optional[int] = None) -> Dict[str, object]:
    """给界面/日志用的可读摘要。"""
    s = get_spec(model, override_ctx=override_ctx, override_out=override_out)
    return {
        "model": str(model or ""),
        "context_window": s.context_window,
        "max_output": s.max_output,
        "output_budget": s.pick_output_budget(),
        "input_budget": s.pick_input_budget(),
        "source": s.source,
        "note": s.note,
        "known": s is not UNKNOWN,
    }
