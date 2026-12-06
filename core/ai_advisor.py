#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""AI 驱动的推荐与整理建议（2026-12-06）。

## 两个功能

1. **推荐**（`advise`）：基于本机现状 + 在线市场，给出「该装什么」
2. **整理**（`organize`）：分析现有 skill / MCP / 插件，指出冗余、过时、重叠

## 设计要点

### 为什么把「采集」和「推理」分开

`_collect_inventory()` 是**纯数据采集**，不调用 LLM，可以单独测试与缓存。
`advise()` / `organize()` 只做「把数据喂给 LLM + 解析结构化输出」。

这样做的原因：LLM 调用慢（10-60s）且要花钱，采集部分应该可复用；
也让「AI 未配置」时仍能返回**规则版**结论（降级路径）。

### 为什么要求 LLM 返回 JSON

推荐结果要在界面上渲染成表格。自由文本无法结构化展示。
提示词里明确要求 JSON，解析失败时降级为纯文本展示（不丢结果）。

### 上下文预算

160 个技能全量描述约 40K 字符，超出多数模型的舒适区且贵。
`_collect_inventory()` 只取**名字 + 一句话描述 + 领域标签**，
并在提示词里说明「这是全量清单的摘要」。
"""

from __future__ import annotations

import json
import re
from typing import Any, Dict, List, Optional

#: 单次分析最多塞给模型的技能数。超出的按「领域」聚合而非逐个列出。
MAX_SKILLS_IN_PROMPT = 200

#: 描述截断长度。只保留判断领域所需的信息。
DESC_CLIP = 120


def _clip(text: str, n: int = DESC_CLIP) -> str:
    s = " ".join(str(text or "").split())
    return s if len(s) <= n else s[: n - 1] + "…"


def _domain_of(name: str, desc: str = "") -> str:
    """给技能打领域标签。用于聚合统计与提示词分组。

    **为什么用前缀规则而非 LLM 分类**：分类本身不该消耗 token，
    且用户看到「飞书 26 个」这类统计时，规则版本可解释、可复现。
    """
    low = (name or "").lower()
    dlow = (desc or "").lower()
    rules = [
        (("lark-", "feishu"), "飞书/Lark"),
        (("sensteed-",), "山子高科规范"),
        (("hermes-", "memory-", "ai-memory"), "Hermes/记忆"),
        (("office", "docx", "pptx", "xlsx", "html-ppt", "slides"), "文档/演示"),
        (("design", "ui-", "canvas", "brand", "taste-", "frontend-"), "设计/UI"),
        (("vercel", "react", "vue", "next"), "前端框架"),
        (("macos", "apple", "homebrew", "jdk-"), "macOS/环境"),
        (("git-", "repo", "terminal-"), "Git/仓库"),
        (("test", "playwright", "dogfood", "debug", "qa"), "测试/质量"),
        (("data", "jupyter", "database", "sql", "pandas"), "数据/分析"),
        (("skill", "mcp", "hermes", "workbuddy"), "平台/工具链"),
        (("security", "semgrep", "codeql", "audit"), "安全"),
        (("docker", "k8s", "deploy"), "部署/运维"),
        (("api", "maven", "gradle", "python-", "code-"), "开发通用"),
    ]
    for keys, label in rules:
        if any(k in low for k in keys):
            return label
    for keys, label in rules:
        if any(k in dlow for k in keys):
            return label
    return "其他"


def _collect_inventory() -> Dict[str, Any]:
    """采集本机现状：技能 / MCP / 插件 / 更新状态。

    纯数据，不调用 LLM。失败项返回空列表而非抛异常 ——
    推荐功能不该因为某一项采集失败而整体不可用。
    """
    out: Dict[str, Any] = {
        "skills": [], "skill_count": 0, "domains": {},
        "mcp_endpoints": [], "clients": [],
        "dsh_plugins": [], "dsh_profile_count": 0,
        "outdated": [], "unknown_source": 0,
    }

    # ---- 技能与客户端 ----
    try:
        from management_snapshot import build_snapshot   # type: ignore
        snap = build_snapshot()
    except Exception:  # noqa: BLE001
        try:
            import subprocess
            import sys
            import os
            r = subprocess.run(
                [sys.executable, os.path.join(os.path.dirname(__file__), "..", "scan.py"),
                 "--management", "--format", "json"],
                capture_output=True, text=True, timeout=180)
            snap = json.loads(r.stdout or "{}")
        except Exception:  # noqa: BLE001
            snap = {}

    sk = (snap.get("skills") or {})
    names = sk.get("skills") or []
    meta = sk.get("skill_meta") or {}
    rows = []
    domains: Dict[str, int] = {}
    for n in names:
        m = meta.get(n) or {}
        desc = _clip(m.get("description") or "")
        dom = _domain_of(n, desc)
        domains[dom] = domains.get(dom, 0) + 1
        rows.append({"name": n, "domain": dom, "desc": desc})
    out["skills"] = rows[:MAX_SKILLS_IN_PROMPT]
    out["skill_count"] = len(names)
    out["domains"] = dict(sorted(domains.items(), key=lambda x: -x[1]))

    # ---- 客户端 ----
    # 从 skills.clients_states 取（每个客户端 → 它的技能启用表），
    # 而不是 snap["agents"]（那是「受管客户端」总表，字段不同）。
    try:
        states = sk.get("clients_states") or []
        out["clients"] = [
            {"name": c.get("name"),
             "skills": sum(1 for v in (c.get("states") or {}).values() if v == "enabled")}
            for c in states if c.get("name")
        ][:40]
    except Exception:  # noqa: BLE001
        pass

    # ---- MCP 端点 ----
    # `list_endpoints(config)` 要传配置；端点库在 config 的 endpoints 段。
    try:
        from endpoint_library import list_endpoints   # type: ignore
        import main_helpers as _mh   # type: ignore
        cfg = _mh.load_config() if hasattr(_mh, "load_config") else {}
        eps = list_endpoints(cfg or {})
        out["mcp_endpoints"] = [
            {"name": e} if isinstance(e, str) else
            {"name": e.get("name"), "url": e.get("url")}
            for e in (eps or [])
        ]
    except Exception:  # noqa: BLE001
        # 回落：直接读 scan.py 已算好的 mcp 段
        mcp = snap.get("mcp") or {}
        lib = mcp.get("endpoints") or mcp.get("library") or []
        out["mcp_endpoints"] = [
            {"name": e.get("name"), "url": e.get("url")}
            for e in lib if isinstance(e, dict)
        ]

    # ---- DSH 插件 ----
    try:
        from dsh_plugins import scan as dsh_scan   # type: ignore
        d = dsh_scan()
        profs = d.get("profiles") or []
        out["dsh_profile_count"] = len(profs)
        seen = set()
        for p in profs:
            for pl in (p.get("plugins") or []):
                n = pl.get("name")
                if n and n not in seen:
                    seen.add(n)
                    out["dsh_plugins"].append({"name": n, "kind": pl.get("kind")})
    except Exception:  # noqa: BLE001
        pass

    # ---- 更新状态（用于识别过时）----
    try:
        from skill_market import check_updates   # type: ignore
        chk = check_updates(refresh=False)
        ups = chk.get("updates") or []
        out["outdated"] = [u["name"] for u in ups if u.get("state") == "outdated"][:30]
        out["unknown_source"] = sum(1 for u in ups if not u.get("source_form"))
    except Exception:  # noqa: BLE001
        pass

    return out


def _market_candidates(keywords: List[str], limit: int = 20) -> List[Dict[str, Any]]:
    """从在线市场拉候选技能（skills.sh）。

    失败返回空列表 —— 推荐功能应能在断网时降级为「只基于本机」。
    """
    out: List[Dict[str, Any]] = []
    seen = set()
    try:
        from skill_market import search as mk_search   # type: ignore
    except Exception:  # noqa: BLE001
        return out
    for kw in keywords[:6]:
        # `search(query, owner=None)` 没有 limit 参数 —— 传它会 TypeError，
        # 而这里 catch Exception 会把失败吞掉，表现为「候选永远是 0」。
        try:
            res = mk_search(kw)
        except Exception:  # noqa: BLE001
            continue
        for r in (res.get("results") or res.get("rows") or []):
            pkg = r.get("package") or r.get("name")
            if not pkg or pkg in seen:
                continue
            seen.add(pkg)
            out.append({"package": pkg, "installs": r.get("installs") or "",
                        "url": r.get("url") or ""})
            if len(out) >= limit:
                return out
    return out


# ---------------- 提示词 ----------------

_SYSTEM = """你是 AI Agent 能力配置顾问。用户在用一套「技能 + MCP + 插件」体系管理多个 IDE/AI Agent。
你的任务基于**真实数据**给出可执行建议，不要编造。

铁律：
1. 只推荐数据里出现过的技能包；不要凭记忆造包名。
2. 每条建议必须能追溯到具体证据（哪个技能冗余、哪个领域空缺）。
3. 承认不确定：「不确定」比编造好。
4. 输出**严格 JSON**，不要 markdown 代码块，不要前后解释文字。
5. **直接给结论，不要长篇推理**。每个 why 字段不超过 40 字。"""

# 注：第 5 条不是风格要求，是性能要求 —— 实测推理模型在「160 技能冗余分析」
# 上 reasoning_tokens 可达 4830，而 max_tokens 是 reasoning + 正文的**总和**。
# 让模型少绕弯子，才能把预算留给正文。


def _inventory_prompt(inv: Dict[str, Any]) -> str:
    doms = ", ".join(f"{k} {v}" for k, v in list((inv.get("domains") or {}).items())[:12])
    skill_lines = "\n".join(
        f"- {s['name']} [{s['domain']}] {s['desc']}"
        for s in (inv.get("skills") or [])[:120]
    )
    return f"""## 用户现状

技能总数：{inv.get('skill_count')}
领域分布：{doms}
客户端：{len(inv.get('clients') or [])} 个
MCP 端点：{[e.get('name') for e in (inv.get('mcp_endpoints') or [])]}
DSH 插件：{[p.get('name') for p in (inv.get('dsh_plugins') or [])][:10]}
DSH profile 数：{inv.get('dsh_profile_count')}
需更新技能：{inv.get('outdated') or '无'}
来源不可追踪：{inv.get('unknown_source')} 个

技能清单（前 120 个）：
{skill_lines}"""


def advise(inv: Optional[Dict[str, Any]] = None,
           keywords: Optional[List[str]] = None) -> Dict[str, Any]:
    """推荐：该装什么。

    先试 AI；AI 不可用时返回**规则版**建议（基于领域分布与缺口规则）。
    """
    from ai_config import chat, is_ready

    inv = inv or _collect_inventory()
    kws = keywords or _default_keywords(inv)
    candidates = _market_candidates(kws)

    if not is_ready():
        return {"ok": True, "source": "rules", "reason": "AI 未配置，使用规则版建议",
                "recommendations": _rule_recommendations(inv, candidates),
                "candidates": candidates, "inventory": inv}

    prompt = _inventory_prompt(inv) + f"""

## 市场候选（skills.sh 实测，installsh 为安装量）
{json.dumps(candidates, ensure_ascii=False, indent=1)}

## 任务
基于上面**真实数据**，给出 3-6 条「该装什么」的推荐。要求：

1. 优先补**真实空缺**（某个领域技能数为 0 或极弱）
2. 候选只能从上表 package 里选；也可以明说「不需要新增」并给理由
3. 每条给出：领域、装什么（package）、为什么（引用现状数据）、优先级（high/mid/low）

输出 JSON：
{{"summary":"一句话总评","recommendations":[{{"domain":"领域","package":"包名或（无需新增）","why":"依据","priority":"high|mid|low"}}],"gaps":["仍存在的能力空缺"]}}"""

    res = chat([{"role": "system", "content": _SYSTEM},
                {"role": "user", "content": prompt}], max_tokens=8192)
    if not res.get("ok"):
        return {"ok": True, "source": "rules",
                "reason": f"AI 调用失败（{res.get('reason')}），已降级为规则版",
                "recommendations": _rule_recommendations(inv, candidates),
                "candidates": candidates, "inventory": inv}

    parsed = _parse_json(res.get("text") or "")
    if not parsed:
        return {"ok": True, "source": "ai-text", "reason": "AI 返回非 JSON，已转纯文本",
                "text": res.get("text"), "candidates": candidates, "inventory": inv}
    return {"ok": True, "source": "ai", "recommendations": parsed.get("recommendations") or [],
            "summary": parsed.get("summary") or "", "gaps": parsed.get("gaps") or [],
            "candidates": candidates, "inventory": inv}


def organize(inv: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    """整理：现有安装的冗余 / 过时 / 重叠分析。"""
    from ai_config import chat, is_ready

    inv = inv or _collect_inventory()

    if not is_ready():
        return {"ok": True, "source": "rules", "reason": "AI 未配置，使用规则版分析",
                "findings": _rule_findings(inv), "inventory": inv}

    prompt = _inventory_prompt(inv) + """

## 任务
分析现有安装的**冗余与过时**，给出可执行的整理建议。要求：

1. 指出**同领域重复**的技能（同一领域 >8 个通常说明冗余）
2. 指出**过时**的（需更新列表里的）
3. 指出**装了但可能没用**的（能判断就给依据，不能判断就说明不确定）
4. 每条给出：类型（redundant/outdated/overlap）、涉及技能、建议动作、风险（low/mid/high）
5. **不要建议删除有强依赖的技能**（如 sensteed-* 是公司规范、hermes-continuity 是强制）

输出 JSON：
{"summary":"一句话总评","findings":[{"type":"redundant|outdated|overlap","skills":["名字"],"action":"建议动作","risk":"low|mid|high","why":"依据"}],"healthy":["健康的部分"]}"""

    res = chat([{"role": "system", "content": _SYSTEM},
                {"role": "user", "content": prompt}], max_tokens=8192)
    if not res.get("ok"):
        return {"ok": True, "source": "rules",
                "reason": f"AI 调用失败（{res.get('reason')}），已降级为规则版",
                "findings": _rule_findings(inv), "inventory": inv}

    parsed = _parse_json(res.get("text") or "")
    if not parsed:
        return {"ok": True, "source": "ai-text", "reason": "AI 返回非 JSON，已转纯文本",
                "text": res.get("text"), "inventory": inv}
    return {"ok": True, "source": "ai", "findings": parsed.get("findings") or [],
            "summary": parsed.get("summary") or "", "healthy": parsed.get("healthy") or [],
            "inventory": inv}


# ---------------- 规则版（AI 未配置时的降级路径）----------------

#: 领域 → 合理上限。超过就提示冗余（这些数字来自 2026-12-06 的实测盘点）。
_DOMAIN_SOFT_CAP = {
    "飞书/Lark": 26,
    "设计/UI": 7,
    "文档/演示": 8,
    "数据/分析": 4,
}

#: 已知的高价值缺口（本机实测为空）。
_KNOWN_GAPS = [
    ("Office 本地文件读写", "office / office-docx / office-pptx / office-xlsx 全部缺失",
     "high"),
    ("pandas / DataFrame 分析", "jupyter-live-kernel 只提供执行环境，无 pandas 方法论",
     "mid"),
]


def _default_keywords(inv: Dict[str, Any]) -> List[str]:
    """按缺口挑市场搜索关键词。"""
    doms = inv.get("domains") or {}
    kws = []
    if doms.get("Office 本地文件读写", 0) == 0:
        kws += ["xlsx", "docx", "pptx"]
    if doms.get("数据/分析", 0) < 4:
        kws += ["pandas", "data analysis"]
    kws += ["research", "knowledge base"]
    return kws[:6]


def _rule_recommendations(inv: Dict[str, Any],
                          candidates: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """规则版推荐：基于「已知缺口 + 领域计数」。"""
    recs: List[Dict[str, Any]] = []
    names = {s["name"] for s in (inv.get("skills") or [])}

    has_office = any(n.startswith("office") for n in names)
    if not has_office:
        recs.append({
            "domain": "文档/演示",
            "package": "anthropics/skills@xlsx（或 @docx / @pptx）",
            "why": "本机无任何 Office 技能，处理 .xlsx/.docx/.pptx 只能靠 HTML 方案",
            "priority": "high",
        })

    has_pandas = any("pandas" in n for n in names)
    if not has_pandas and (inv.get("domains") or {}).get("数据/分析", 0) < 4:
        hit = next((c for c in candidates if "pandas" in c["package"].lower()), None)
        recs.append({
            "domain": "数据/分析",
            "package": hit["package"] if hit else "jeffallan/claude-skills@pandas-pro",
            "why": "数据/分析领域只有 jupyter-live-kernel + data-visualization，缺 DataFrame 能力",
            "priority": "mid",
        })

    if not recs:
        recs.append({"domain": "通用", "package": "（无需新增）",
                     "why": "各主要领域均有覆盖", "priority": "low"})
    return recs


def _rule_findings(inv: Dict[str, Any]) -> List[Dict[str, Any]]:
    """规则版整理：领域超限 + 过时 + 来源不可追踪。"""
    findings: List[Dict[str, Any]] = []
    doms = inv.get("domains") or {}

    for dom, cap in _DOMAIN_SOFT_CAP.items():
        n = doms.get(dom, 0)
        if n > cap:
            findings.append({
                "type": "redundant", "skills": [f"{dom} 共 {n} 个"],
                "action": f"该领域 {n} 个，超出合理上限 {cap}，建议按实际使用裁剪",
                "risk": "mid",
                "why": "同领域过多会让提示词互相竞争，降低命中准确率",
            })

    outdated = inv.get("outdated") or []
    if outdated:
        findings.append({
            "type": "outdated", "skills": outdated,
            "action": "运行 --market check 后逐个升级",
            "risk": "low", "why": "上游有新提交",
        })

    unknown = inv.get("unknown_source") or 0
    if unknown:
        findings.append({
            "type": "overlap", "skills": [f"{unknown} 个来源不可追踪"],
            "action": "补 source 登记，或接受手动管理",
            "risk": "low", "why": "无来源信息的技能永远不会提示更新",
        })

    if not findings:
        findings.append({"type": "redundant", "skills": [],
                         "action": "未发现明显冗余", "risk": "low",
                         "why": "各领域数量在合理范围内"})
    return findings


def _parse_json(text: str) -> Optional[Dict[str, Any]]:
    """从 LLM 输出里抠 JSON。容忍 ```json 包裹与前后解释。"""
    s = (text or "").strip()
    if not s:
        return None
    # 去掉 markdown 代码围栏
    s = re.sub(r"^```(?:json)?\s*", "", s)
    s = re.sub(r"\s*```$", "", s)
    try:
        obj = json.loads(s)
        return obj if isinstance(obj, dict) else None
    except json.JSONDecodeError:
        pass
    # 找第一个 { 到最后一个 }
    i, j = s.find("{"), s.rfind("}")
    if i >= 0 and j > i:
        try:
            obj = json.loads(s[i:j + 1])
            return obj if isinstance(obj, dict) else None
        except json.JSONDecodeError:
            return None
    return None
