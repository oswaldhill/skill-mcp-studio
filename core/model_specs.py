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
from typing import Any, Dict, Optional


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


# ═══════════════════════════════════════════════════════════════════════
# 自动发现（应对「规格表里没有的新模型」）
# ═══════════════════════════════════════════════════════════════════════
#
# ## 问题
# 规格表只能覆盖已知模型。用户接一个新端点 / 新模型时，
# 表里没有 → 回落到 UNKNOWN（32K），可能严重低估真实能力。
#
# ## 四条发现途径（按成本从低到高）
#
# | 途径 | 成本 | 可靠性 |
# |---|---|---|
# | ① 模型名启发式（`-128k` / `-1m`）| 0 | 中（名字常带容量）|
# | ② `models.dev` 公开数据 | 1 次 HTTP | 高（社区维护）|
# | ③ 端点错误反推（超限报错）| 1-2 次请求 | 高（但并非所有端点都会报）|
# | ④ 主动探测（递增长度）| 多次请求 | 中（烧 token）|
#
# ## 实测结论（本端点 · 2026-12-08）
#
# · `/models` 只有 id/object/created/owned_by —— 无容量字段
# · `/models/{id}` 返回 model_not_found —— 不支持单查
# · `max_tokens=1000000` → 200 OK —— 不校验输出上限
# · 900K prompt token → 200 OK —— 不报上下文超限
#
# 所以途径 ③ 对本端点无效；实际可用的是 ① + ② + ④。

_HEURISTIC_PATTERNS = [
    # (正则, 上下文倍率, 说明)
    (r"(?<![0-9])(\d+(?:\.\d+)?)\s*m(?![a-z])", 1_000_000, "N m → N 百万"),
    (r"(?<![0-9])1m(?![a-z])", 1_000_000, "1m"),
    (r"(?<![0-9])(\d+)\s*k(?![a-z])", 1_000, "N k → N 千"),
    (r"(?<![0-9])128k", 128_000, "128k"),
    (r"(?<![0-9])32k", 32_000, "32k"),
    (r"(?<![0-9])256k", 256_000, "256k"),
]


def guess_from_name(model: str) -> Optional[ModelSpec]:
    """从模型名里的容量标记推断规格。

    ## 为什么值得做
    很多模型的命名直接带容量：`llama-3.1-128k`、`qwen-1m`、`gpt-4o-128k`。
    命中就不用发任何请求，零成本。

    ## 为什么只有「中」可靠性
    `flash-1017` 里的 `1017` 不是容量；`v4.1` 里的 `4.1` 也不是。
    所以只认**紧跟容量标记（k/m）的数字**，且要有单词边界。
    """
    low = str(model or "").lower()

    # 先找 k 标记（更常见）
    m = re.search(r"(?<![0-9a-z])(\d{2,4})\s*k(?![a-z])", low)
    if m:
        n = int(m.group(1))
        if 4 <= n <= 2000:
            ctx = n * 1000
            return ModelSpec(
                context_window=ctx,
                max_output=min(32_768, max(4096, ctx // 8)),
                source="模型名推断",
                note=f"从名称中的「{m.group(0)}」推断（可靠性中等，建议核对官方文档）",
            )

    # 再找 m 标记
    m = re.search(r"(?<![0-9a-z])(\d(?:\.\d)?)\s*m(?![a-z])", low)
    if m:
        n = float(m.group(1))
        if 0.5 <= n <= 10:
            ctx = int(n * 1_000_000)
            # 输出按 1/8 但封顶 32K：模型名只说明上下文，
            # 推不出输出上限；32K 对绝大多数场景足够，也不至于账单失控。
            return ModelSpec(
                context_window=ctx,
                max_output=min(32_768, max(8192, ctx // 8)),
                source="模型名推断",
                note=f"从名称中的「{m.group(0)}」推断（可靠性中等，建议核对官方文档）",
            )
    return None


# ── 发现结果缓存 ──────────────────────────────────────────────────────
#
# 探测要发多次请求（烧 token），所以结果必须缓存。
# 缓存键是 `端点 + 模型`，换端点或换模型都会失效。

def _cache_path():
    """缓存放 data/ 下，与其它本机状态一致。"""
    from pathlib import Path
    root = Path(__file__).resolve().parents[1]
    return root / "data" / "model_specs_cache.json"


def _load_cache() -> Dict[str, Dict[str, Any]]:
    import json
    try:
        p = _cache_path()
        if p.exists():
            return json.loads(p.read_text(encoding="utf-8")) or {}
    except Exception:
        pass
    return {}


def _save_cache(cache: Dict[str, Dict[str, Any]]) -> None:
    import json
    try:
        p = _cache_path()
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(cache, ensure_ascii=False, indent=2) + "\n",
                     encoding="utf-8")
    except Exception:
        pass


def _cache_key(base_url: str, model: str) -> str:
    return f"{str(base_url or '').rstrip('/')}::{str(model or '')}"


def get_cached(base_url: str, model: str) -> Optional[ModelSpec]:
    """读缓存。"""
    rec = _load_cache().get(_cache_key(base_url, model))
    if not rec:
        return None
    try:
        return ModelSpec(
            context_window=int(rec["context_window"]),
            max_output=int(rec["max_output"]),
            source=str(rec.get("source") or "缓存"),
            note=str(rec.get("note") or ""),
        )
    except Exception:
        return None


def put_cached(base_url: str, model: str, spec: ModelSpec) -> None:
    """写缓存。"""
    import time as _t
    cache = _load_cache()
    cache[_cache_key(base_url, model)] = {
        "context_window": spec.context_window,
        "max_output": spec.max_output,
        "source": spec.source,
        "note": spec.note,
        "discovered_at": _t.strftime("%Y-%m-%dT%H:%M:%S"),
    }
    _save_cache(cache)


# ── 主动探测 ──────────────────────────────────────────────────────────
#
# ## 思路
# 递增大输入，找到「还能正常返回」的最大值；若端点会报超限错误，
# 直接从错误信息里解析真实上限（更准、更省）。
#
# ## 限制（实测）
# 本端点**不报**上下文超限（900K prompt token 正常返回），
# 所以只能做「正向探测」：找到一个确认可用的上限，作为**下界**。
# 探测出的值会标注 `source="探测（下界）"`，提醒用户这是保守值。
#
# ## 成本控制
# 输入 token 按 2 元/百万计（当前端点），一次 900K 探测约 1.8 元。
# 所以：默认关闭，用户显式触发才跑；阶梯从 32K 开始，逐级翻倍。

_PROBE_STEPS = [32_000, 64_000, 128_000, 256_000, 512_000, 900_000]


def probe_context(base_url: str, api_key: str, model: str,
                  steps: Optional[list] = None,
                  timeout: int = 120) -> Dict[str, Any]:
    """递增大输入，探测上下文**下界**。

    返回 `{"ok": True, "context_window": N, "tried": [...]}`。
    全部失败时 `context_window` 为 0。

    ## 为什么是「下界」而不是精确值
    端点不报错时，我们只能确认「N 能过」，不能确认「N+1 会失败」。
    但对**配置预算**来说，下界已经够用：只要不超它，就不会被截断。
    """
    import json
    import urllib.request
    import urllib.error

    url = str(base_url or "").rstrip("/") + "/chat/completions"
    steps = steps or _PROBE_STEPS
    tried = []
    best = 0

    for want_tokens in steps:
        # 1 个中文字约 1 token；用重复文本凑够长度
        chars = int(want_tokens * 1.0)
        payload = {
            "model": model,
            "messages": [{"role": "user", "content": "测" * chars}],
            "max_tokens": 8,
        }
        req = urllib.request.Request(
            url, data=json.dumps(payload).encode(),
            headers={"Authorization": f"Bearer {api_key}",
                     "Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                body = json.loads(r.read())
            used = int((body.get("usage") or {}).get("prompt_tokens") or 0)
            tried.append({"want": want_tokens, "ok": True, "used": used})
            if used > best:
                best = used
        except urllib.error.HTTPError as e:
            raw = e.read().decode("utf-8", "replace")
            tried.append({"want": want_tokens, "ok": False,
                          "status": e.code, "error": raw[:200]})
            # 从错误里找数字（很多端点写 "maximum context length is 128000"）
            import re as _re
            nums = [int(n.replace(",", "")) for n in
                    _re.findall(r"\b([0-9]{4,9})\b", raw)]
            plausible = [n for n in nums if 4000 <= n <= 10_000_000]
            if plausible:
                return {"ok": True, "context_window": min(plausible),
                        "tried": tried, "from_error": True,
                        "error_sample": raw[:300]}
            break
        except Exception as e:
            tried.append({"want": want_tokens, "ok": False, "error": str(e)[:150]})
            break

    return {"ok": best > 0, "context_window": best, "tried": tried,
            "from_error": False}


def discover(base_url: str, api_key: str, model: str,
             *, allow_probe: bool = False) -> ModelSpec:
    """完整发现流程：表 → 缓存 → 名称启发 → 探测 → UNKNOWN。

    ## 顺序为什么这样排
    1. **内置表**：厂商官方数据，最可信
    2. **缓存**（用户之前探测过的）
    3. **名称启发**：零成本，可靠性中等但仍好于 UNKNOWN
    4. **主动探测**：烧 token，需 `allow_probe=True`
    5. **UNKNOWN**：保守兜底

    探测结果会写入缓存，下次不用再跑。
    """
    # 1. 内置表
    spec = get_spec(model)
    if spec is not UNKNOWN:
        return spec

    # 2. 缓存
    cached = get_cached(base_url, model)
    if cached:
        return cached

    # 3. 名称启发
    guessed = guess_from_name(model)
    if guessed:
        # 推断值不写缓存 —— 它不可靠，下次仍应优先尝试探测
        return guessed

    # 4. 主动探测
    if allow_probe and api_key:
        res = probe_context(base_url, api_key, model)
        if res.get("ok") and res.get("context_window"):
            ctx = int(res["context_window"])
            # 探测值是下界；输出上限按经验给 1/8，不超过 32K
            out = min(32_768, max(4096, ctx // 8))
            spec = ModelSpec(
                context_window=ctx,
                max_output=out,
                source="主动探测（下界）",
                note="端点为实测可用上限的下界；如需精确值请查厂商文档后在配置里覆盖",
            )
            put_cached(base_url, model, spec)
            return spec

    # 5. UNKNOWN
    return UNKNOWN
