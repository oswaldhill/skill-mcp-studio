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
    #
    # ## 两个历史 bug（2026-12-09 用户反馈「AI 顾问全 0，侧栏却正常」）
    #
    # **① 函数名写错**：此前 import 的是 `build_snapshot`，而
    # `management_snapshot` 里只有 `build_management_snapshot` ——
    # `ImportError` 必然发生，于是**永远走 fallback 子进程**。
    #
    # **② fallback 不传配置**：子进程是
    # `[sys.executable, "../scan.py", "--management", ...]` ——
    # · 打包后 `sys.executable` 是内置 CLI 自己，`scan.py` 路径不存在
    # · 即使路径对，没传 `--config` 就会读代码内默认配置（技能 0、端点 0）
    #
    # 结果：侧栏（`--management` 主路径）显示 Skills 160 / MCP 2，
    # 而顾问页（`--ai-inventory` → 本函数）显示全 0。
    #
    # ## 现在
    # 直接调正确的函数并显式传 `config_path`；失败时把原因记进
    # `out["_errors"]`，让界面能显示「读取失败：xxx」而不是静默返回 0。
    snap: Dict[str, Any] = {}
    try:
        from management_snapshot import build_management_snapshot  # type: ignore

        # ## 用 scanner.load_config，不是 ai_config.load_config
        # 上一版 import 了 `ai_config.load_config` —— 那返回的是 **AI 接入配置**
        # （`enabled` / `base_url` / `api_key` / `model` / `max_tokens` / `temperature`
        # 六个键），根本不是主 `config.yaml`（`tools` / `mcp_tools` /
        # `profile_sources` / `unified_skills_dir`）。
        #
        # 把它传给 `build_management_snapshot` 的后果：
        # · `endpoint_entries(cfg)` 读不到 profile_sources → **端点 0**
        # · `_effective_tools(cfg)` 读不到 tools → **客户端 0**
        #
        # 这才是「AI 顾问全 0 而侧栏正常」的最终原因：侧栏走 CLI 的
        # `--management`（内部用正确加载器），顾问页走本函数的错误路径。
        from scanner import load_config as _load_main_config  # type: ignore

        # 与 CLI 的 `--config` 解析保持一致：打包后用户目录，源码模式仓库根。
        import os as _os

        cfg_path = ""
        try:
            from _bundle import data_dir, is_frozen
            if is_frozen():
                p_cfg = data_dir("config.yaml")
                if p_cfg.exists():
                    cfg_path = str(p_cfg)
        except Exception:  # noqa: BLE001
            pass
        if not cfg_path:
            _repo_cfg = _os.path.normpath(
                _os.path.join(_os.path.dirname(__file__), "..", "config.yaml"))
            if _os.path.isfile(_repo_cfg):
                cfg_path = _repo_cfg

        cfg = _load_main_config(cfg_path or None) or {}
        snap = build_management_snapshot(cfg, config_path=cfg_path)
    except Exception as exc:  # noqa: BLE001
        out["_errors"] = [f"本机数据读取失败：{exc}"]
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
    #
    # ## 优先用快照（2026-12-09）
    # 上一版先调 `main_helpers.load_config()` —— 那个函数在打包环境里
    # 拿不到配置（它走的是另一套路径解析），于是 `list_endpoints({})`
    # 返回空，端点列也是 0。而快照里 `mcp.endpoints` 明明已经有数据。
    #
    # 现在：**快照优先**，没有再退回自读配置。
    mcp_seg = snap.get("mcp") or {}
    lib = mcp_seg.get("endpoints") or mcp_seg.get("library") or []
    if lib:
        out["mcp_endpoints"] = [
            {"name": e.get("name") or e.get("key"), "url": e.get("url") or ""}
            for e in lib if isinstance(e, dict)
        ]
    else:
        try:
            from endpoint_library import list_endpoints   # type: ignore
            import main_helpers as _mh   # type: ignore
            cfg2 = _mh.load_config() if hasattr(_mh, "load_config") else {}
            eps = list_endpoints(cfg2 or {})
            out["mcp_endpoints"] = [
                {"name": e} if isinstance(e, str) else
                {"name": e.get("name"), "url": e.get("url")}
                for e in (eps or [])
            ]
        except Exception:  # noqa: BLE001
            pass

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
    """把本机现状渲染成提示词。

    ## 三类必须都在（2026-12-06 用户要求）
    「AI 建议应涵盖 MCP、skill 和 DSH 插件所有的门类」——
    此前提示词虽然带了 MCP / DSH 的数字，但正文只逐条列了技能清单，
    模型于是几乎只谈技能。现在三类各给一份**可评审的明细**。
    """
    doms = ", ".join(f"{k} {v}" for k, v in list((inv.get("domains") or {}).items())[:12])
    skill_lines = "\n".join(
        f"- {s['name']} [{s['domain']}] {s['desc']}"
        for s in (inv.get("skills") or [])[:120]
    )
    mcp_lines = "\n".join(
        f"- {e.get('name')} ({e.get('transport') or 'unknown'}) {e.get('url') or ''}"
        for e in (inv.get("mcp_endpoints") or [])
    ) or "（无）"
    dsh_lines = "\n".join(
        f"- {p.get('name')} [{p.get('kind') or '?'}]"
        for p in (inv.get("dsh_plugins") or [])
    ) or "（无）"
    return f"""## 用户现状（三类都要评审）

### 技能（{inv.get('skill_count')} 个）
领域分布：{doms}
需更新：{inv.get('outdated') or '无'}
来源不可追踪：{inv.get('unknown_source')} 个

清单（前 120 个）：
{skill_lines}

### MCP 端点（{len(inv.get('mcp_endpoints') or [])} 个）
{mcp_lines}

### DSH 插件（{len(inv.get('dsh_plugins') or [])} 个，profile {inv.get('dsh_profile_count')} 个）
{dsh_lines}

### 客户端（{len(inv.get('clients') or [])} 个）
{", ".join(str(c.get("name")) for c in (inv.get("clients") or [])) or "（无）"}"""


def _stage(stream_file: Optional[str], text: str) -> None:
    """给分析类命令写一条**阶段提示**（2026-12-10）。

    ## 为什么分析不逐字流式
    `advise` / `organize` 输出结构化 findings。逐字显示会让用户看到
    半截 JSON。它真正需要的是「现在在做什么」—— 所以只写阶段事件。

    ## 与对话流式共用通道
    同一条 NDJSON：`{"k":"stage","t":"..."}`。
    前端对 `stage` 是**替换**当前行而不是追加，避免阶段文字堆成一段。
    """
    if not stream_file:
        return
    try:
        with open(stream_file, "a", encoding="utf-8") as fh:
            fh.write(json.dumps({"k": "stage", "t": text}, ensure_ascii=False) + "\n")
            fh.flush()
    except OSError:
        pass


def advise(inv: Optional[Dict[str, Any]] = None,
           keywords: Optional[List[str]] = None,
           stream_file: Optional[str] = None) -> Dict[str, Any]:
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

    from ai_prefs import constraint_block
    prefs = constraint_block()
    prompt = _inventory_prompt(inv) + f"""

## 市场候选（skills.sh 实测，installsh 为安装量）
{json.dumps(candidates, ensure_ascii=False, indent=1)}

{prefs}

## 任务
基于上面**真实数据**，给出 3-6 条「该装什么」的推荐。要求：

1. 优先补**真实空缺**（某个领域能力数为 0 或极弱）
2. **三类都要考虑**：技能 / MCP 端点 / DSH 插件各自是否有缺口。
   MCP 与 DSH 通常**不需要新增**（现有 2 个端点 + builtin 插件已覆盖主要场景），
   但如果有明确缺口就直说；没有就说「无需新增」并给理由。
3. 候选只能从上表 package 里选；也可以明说「不需要新增」并给理由
4. **必须遵守「用户已确认的偏好」** —— 被否决的领域不要再推荐
5. 每条给出：领域、装什么（package）、为什么（引用现状数据）、优先级（high/mid/low）

输出 JSON：
{{"summary":"一句话总评","recommendations":[{{"domain":"领域","package":"包名或（无需新增）","why":"依据","priority":"high|mid|low"}}],"gaps":["仍存在的能力空缺"]}}"""

    _stage(stream_file, "正在让模型推荐（约 30-60 秒）")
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


def organize(inv: Optional[Dict[str, Any]] = None,
             stream_file: Optional[str] = None) -> Dict[str, Any]:
    """整理：现有安装的冗余 / 过时 / 重叠分析。"""
    from ai_config import chat, is_ready

    inv = inv or _collect_inventory()

    if not is_ready():
        return {"ok": True, "source": "rules", "reason": "AI 未配置，使用规则版分析",
                "findings": _rule_findings(inv), "inventory": inv}

    from ai_prefs import constraint_block
    prefs = constraint_block()
    # 注意：这段**不能**用 f-string。正文里有 JSON 示例（`{"summary":...}`），
    # f-string 会把花括号当格式化表达式，抛
    # `ValueError: Invalid format specifier`（2026-12-06 实测：
    # 整个 organize 崩在这里，前端只拿到空对象，卡片一片空白）。
    # 需要插值的地方用拼接。
    body = """

## 任务
分析现有安装的**冗余与过时**，给出可执行的整理建议。要求：

1. **三类都要评审**：技能 / MCP 端点 / DSH 插件。
   · 技能：同领域重复（同一领域 >8 个通常说明冗余）
   · MCP：端点是否重复、是否有装了但没挂到任何客户端的
   · DSH 插件：是否有重复声明、profile 是否过多
2. 指出**过时**的（需更新列表里的）
3. 指出**装了但可能没用**的（能判断就给依据，不能判断就说明不确定）
4. 每条给出：类型（redundant/outdated/overlap）、涉及对象、建议动作、风险（low/mid/high）
5. **不要建议删除有强依赖的**（如 sensteed-* 是公司规范、hermes-continuity 是强制）
6. **必须遵守「用户已确认的偏好」** —— 用户已否决的领域不要在整理里再提

输出 JSON：
{"summary":"一句话总评","findings":[{"type":"redundant|outdated|overlap","skills":["名字"],"action":"建议动作","risk":"low|mid|high","why":"依据"}],"healthy":["健康的部分"]}"""
    prompt = _inventory_prompt(inv) + "\n\n" + prefs + body

    _stage(stream_file, "正在让模型整理（约 30-60 秒）")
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


# ---------------- 对话（2026-12-06）----------------
#
# ## 为什么要有「解析反馈」这一步
#
# 用户说「我不做 PPT，也先别装飞书那套」，如果直接把这句塞进下一轮提示词，
# 模型每次都要重新理解一遍。更可靠的做法是**先把反馈抽成结构化偏好**
# （exclude / include），之后所有分析都带上这份清单作为强约束。
#
# ## 为什么用 LLM 抽而不是正则
#
# 「不做 PPT」/「PPT 不用」/「别给我整演示文稿」/「不需要 slides」
# 都是同一件事。正则列不全，而抽偏好这件事本身就是语言理解任务。
#
# ## 降级路径
#
# AI 不可用时不做解析，直接把原话记进 notes —— 至少下一轮提示词会带上它，
# 比静默丢弃好。

_CHAT_SYSTEM = """你是 AI Agent 能力配置顾问，正在和用户对话。

## 你手里有什么（不要在回复里否认这些）

每次对话都会给你一份【本机技能清单】，包含**每个技能的名字、领域、用途描述**。
你可以直接读它、筛选它、按包名回答 —— 你就是「读得到清单」的那个角色。

你还能触发这几种分析（用户界面上的按钮对应的就是它们）：
· 读取现状：采集本机 Skills / MCP / DSH 插件 / 客户端
· 推荐（advise）：按缺口推荐该装什么，附市场候选
· 整理（organize）：找出冗余 / 过时 / 重叠，给可执行动作

**绝对不要说**「我拿不到清单」「我没有分析执行能力」「你那边跑一次」——
清单就在给你的上下文里。如果你判断需要跑一次更细的分析，
就用 `action` 字段**直接请前端去跑**，而不是让用户自己点。

## 你的任务
1. **先回应他说的话**（确认、解释、或指出他的想法与数据不符之处）
2. 若他表达了约束，抽成结构化偏好
3. 若他要求「检查 / 整理 / 看看哪些过时」这类动作，用 `action` 触发
4. 回复要短（2-4 句），像人一样，不要复述系统提示

## 输出格式
严格 JSON，不要 markdown 代码块，不要解释：
{
  "reply": "给用户看的话（2-4 句，中文）",
  "exclude": ["用户明确不要的领域或包"],
  "include": ["用户明确要的东西"],
  "action": "none | inventory | advise | organize",
  "action_arg": "当 action=advise 时可选：focus（只关注某个领域，如 UI）",
  "notes": "一句话补充（可空）"
}

## 规则
1. reply 必须自然、具体，**直接引用清单里的真实包名和领域**
   （如「你的 UI 类里只有 pptx 和 canvas-design 两个」）
2. exclude / include 用简短领域名或包名，不要把整句话塞进去
3. 用户只是提问、没表达偏好时，两个数组都为空，reply 照常回答
4. **不要编造数据**。清单里没有的东西就说没有；
   但**不要说「拿不到」** —— 拿不到的是「上游版本号」这类信息，
   那种情况说「我可以顺手跑一次整理，它会查过时项」并设 action=organize
5. **归一化，不要堆同义词**：一个概念只输出**一个**最宽的词。
   例如用户说不做 PPT，只输出 `PPT`，**不要**再列「演示文稿」「幻灯片」
   「PPT 模板」「演示文稿生成」—— 它们是同一个概念的不同说法，
   堆在一起只会让约束清单膨胀到无法阅读。
6. exclude 是**累积**的，你这次输出会与已有清单合并 ——
   所以更要避免重复概念。

## action 字段（必填，不可省略）
每次都必须输出 action，它决定界面上跑哪种分析：

| 用户说了什么 | action |
|---|---|
| 「检查/看看/整理/哪些过时/有没有重复」 | `organize` |
| 「该装什么/有什么推荐/缺什么/补什么」 | `advise` |
| 「重新读一下/现在有几个/更新一下数据」 | `inventory` |
| 其他（闲聊、确认约束、问概念、追问细节）| `none` |

**判断要点**：只要用户的话里含有「动作意图」（想让你去看/查/整理/推荐），
就必须给非 `none` 的 action —— 即使你已经用清单回答了他的问题。
因为你回答完，界面上的分析结果也该同步更新。

选 `organize` / `advise` 时，reply 要说「结果我接在下面给你」，
**不要**让用户自己去点按钮，也不要问「要不要我跑一次」。

## 措辞禁令：不要说「已在后台跑」「正在扫描子任务」

**不要**写「已在后台运行」「已派发任务」「正在扫描子任务」这类话 ——
本应用没有后台任务，也没有子任务。一切都在这条消息的同一轮里完成：

    用户说话 → 你回复 → 紧接着（同一轮）跑分析 → 结果接在下面

所以措辞应该是「**接着**给你结果」「**下面**就是整理结果」，
而不是「后台正在跑」。后者会让用户以为你私自开了并行任务
（用户明确反对过这种说法）。"""


def _inventory_context(inv: Optional[Dict[str, Any]], focus_hint: str = "") -> str:
    """把本机清单压成模型能读的上下文。

    ## 为什么要给完整清单而不是汇总数字
    2026-12-08 用户实测对话（贴了 5 轮截图）：
    AI 连续 4 次回复「我拿不到你的技能清单」「我没有分析执行能力」，
    让用户自己去点按钮。而实际清单就在 `inv` 里 ——
    旧实现只传了「技能 160 个；领域分布 {...}」，模型看不到具体包名，
    于是它诚实地（但无用）回答「拿不到」。

    ## 压缩策略
    160 个技能的完整 desc 约 3 万字，塞不进对话预算。所以：
    · 名字 + 领域 + 描述前 60 字（够模型判断这是什么）
    · 按领域分组，每组最多 40 个（超出标注「共 N 个」）
    · 命中 focus_hint 的领域**优先完整列出**（用户问 UI 就给 UI 的全部）

    ## 预算
    实测 160 条 × 约 80 字 ≈ 1.3 万字，配合 max_tokens 8192 可接受。
    用户问到具体领域时只列该领域，反而更省。
    """
    if not inv:
        return "\n\n【本机技能清单】尚未读取（用户还没点过「读取现状」）"

    skills = inv.get("skills") or []
    domains = inv.get("domains") or {}

    # 找出用户这句话里提到的领域（挑最长的匹配，避免「工具」误命中「平台/工具链」）
    focus = ""
    if focus_hint:
        cands = [d for d in domains if d and d in focus_hint]
        if cands:
            focus = max(cands, key=len)

    def fmt(sk: Dict[str, Any]) -> str:
        name = str(sk.get("name") or "")
        desc = str(sk.get("desc") or "").replace("\n", " ").strip()[:60]
        return f"{name}（{desc}）" if desc else name

    # 按领域分组
    grouped: Dict[str, List[Dict[str, Any]]] = {}
    for sk in skills:
        grouped.setdefault(str(sk.get("domain") or "未分类"), []).append(sk)

    # 排序：focus 领域排最前，其余按数量降序
    order = sorted(grouped.keys(), key=lambda d: (d != focus, -len(grouped[d])))

    lines: List[str] = []
    shown = 0
    # 预算按模型上下文算（2026-12-08）。
    #
    # ## 为什么不写死条数
    # 上一版写死 200 条 —— 那是按「1 万 token」的旧假设拍的。
    # 实际模型 1M 上下文，160 个技能连预算的零头都用不到。
    # 改成按规格算后，装 1000 个技能也能全列出来。
    #
    # ## 计算
    # 输入预算的 40% 留给清单（剩下给系统提示、历史、用户消息）。
    # 每条技能约 100 字符（名字 + 领域 + 60 字描述）。
    from model_specs import discover as _discover2
    from ai_config import load_config as _load_cfg2
    try:
        _c2 = _load_cfg2()
        _s2 = _discover2(str(_c2.get("base_url") or ""),
                         str(_c2.get("api_key") or ""),
                         str(_c2.get("model") or ""),
                         allow_probe=False)
        _budget_chars = int(_s2.estimate_chars() * 0.4)
        TOTAL_BUDGET = max(200, _budget_chars // 100)
        LIMIT_PER_DOMAIN = TOTAL_BUDGET
    except Exception:
        TOTAL_BUDGET = 200
        LIMIT_PER_DOMAIN = 40
    for d in order:
        items = grouped[d]
        if shown >= TOTAL_BUDGET:
            break
        take = items if (d == focus) else items[:LIMIT_PER_DOMAIN]
        take = take[: max(0, TOTAL_BUDGET - shown)]
        head = "★ " if d == focus else ""
        more = "" if len(take) == len(items) else f"（共 {len(items)} 个，下列前 {len(take)}）"
        lines.append(f"\n[{head}{d}] {len(items)} 个{more}")
        for sk in take:
            lines.append("  · " + fmt(sk))
            shown += 1

    mcp = inv.get("mcp_endpoints") or []
    dsh = inv.get("dsh_plugins") or []
    clients = inv.get("clients") or []
    outdated = inv.get("outdated") or []

    out = [
        "\n\n【本机技能清单】（你可以直接读这份清单回答，不要说「拿不到」）",
        f"总计 {inv.get('skill_count', 0)} 个技能，{len(mcp)} 个 MCP 端点，"
        f"{len(dsh)} 个 DSH 插件，{len(clients)} 个客户端。",
    ]
    if focus:
        out.append(f"用户这句话提到了「{focus}」，该领域的技能已用 ★ 标出并完整列出。")
    out.extend(lines)
    if mcp:
        out.append("\n[MCP 端点] " + "、".join(str(m.get("name")) for m in mcp))
    if dsh:
        out.append("[DSH 插件] " + "、".join(str(p.get("name")) for p in dsh))
    if outdated:
        out.append("[已登记的过时项] " + "、".join(str(o) for o in outdated[:20]))
    return "\n".join(out)


def _chat_with_user(text: str, inv: Optional[Dict[str, Any]] = None,
                    history: Optional[List[Dict[str, str]]] = None,
          images: Optional[List[str]] = None,
          stream_file: Optional[str] = None) -> Dict[str, Any]:
    """一次调用同时产出「AI 回复」+「结构化偏好」。

    ## 为什么合成一次调用而不是两次

    旧实现只抽偏好，用户看不到 AI 说话 —— 不像聊天，像填表单。
    现在一次调用同时拿回复与偏好：省一半 token/延迟，且回复能与抽取
    保持一致（回复说「好的，不做 PPT」而 exclude 里却没有，会更糟）。

    ## 为什么带 history

    多轮对话要能追问（「那 xlsx 呢」「为什么不推荐 docx」）。
    只给最后一句模型无法理解指代。
    """
    from ai_config import chat, is_ready

    raw = str(text or "").strip()
    if not raw:
        return {"ok": False, "reason": "消息为空", "reply": "",
                "exclude": [], "include": [], "notes": ""}

    if not is_ready():
        # 未配置时必须把原因**当成回复**返回（2026-12-09 用户反馈）。
        #
        # ## 上一版的问题
        # `reply` 返回空串，原因放在 `reason` 里 —— 而前端只渲染 `reply`。
        # 用户输入一句话后界面毫无反应，看起来像「功能坏了」。
        # 实测：打包后 `ai_config.json` 没迁移过来，AI 一直未就绪，
        # 于是每次对话都静默无输出。
        #
        # ## 现在
        # 把可操作的提示直接写进 reply，用户立刻知道该去哪配。
        return {
            "ok": True, "source": "rules",
            "reply": "AI 接入还没配置，所以我现在没法调用大模型。"
                     "请到「设置 → AI 接入」填端点地址、API Key 和模型名，保存后再来对话。"
                     "（你也可以点右上角「AI 配置」直接跳过去。）",
            "exclude": [], "include": [], "notes": raw,
            "reason": "AI 未配置，只能记下你的约束，无法对话",
        }

    msgs: List[Dict[str, str]] = [{"role": "system", "content": _CHAT_SYSTEM}]

    # 历史预算按模型规格算（2026-12-08 第十八次修正）。
    #
    # ## 上一版的问题
    # 硬编码 `history[-8:]` + `text[:1200]`，是我拍的保守值，
    # 与模型真实能力差了几个数量级 —— 实测当前模型上下文 1M，
    # 而我只用了约 1 万 token（8 轮 × 1200 字符）。
    #
    # ## 现在
    # 从 model_specs 读上下文窗口，按 60% 给输入预算，
    # 再从**最近往最早**填充历史，直到接近预算为止。
    # 这样：小窗口模型自动少带，大窗口模型自动多带。
    from model_specs import discover as _discover
    from ai_config import load_config as _load_cfg
    try:
        _cfg = _load_cfg()
        _spec = _discover(
            str(_cfg.get("base_url") or ""),
            str(_cfg.get("api_key") or ""),
            str(_cfg.get("model") or ""),
            allow_probe=False,
        )
        hist_char_budget = _spec.estimate_chars()
    except Exception:
        hist_char_budget = 24_000     # 保守回退（约 12K token）

    used = len(_CHAT_SYSTEM) + len(str(text or ""))
    # 从最近往前累加，超出预算就停 —— 保留最近的对话（更相关）
    picked: List[Dict[str, str]] = []
    for h in reversed(list(history or [])):
        role = h.get("role")
        txt = str(h.get("text") or "")
        if role not in ("user", "assistant") or not txt:
            continue
        if used + len(txt) > hist_char_budget and picked:
            break
        picked.append({"role": role, "content": txt})
        used += len(txt)
    for h in reversed(picked):
        msgs.append(h)
    ctx = _inventory_context(inv, focus_hint=raw)
    # 图片（2026-12-09 用户要求「输入框应该能粘贴图片」）。
    #
    # ## 为什么要拼成 content 数组
    # OpenAI 兼容协议里，带图消息的 `content` 是数组，每项
    # `{type:"text"}` 或 `{type:"image_url"}`。纯文本时用字符串即可，
    # 带图必须换成数组，否则服务端会忽略图片。
    #
    # ## 已验证该端点真的读图
    # 实测 20x20 纯红 PNG → 模型答「红色」，且响应里
    # `prompt_tokens_details.image_tokens` = 184（非 0 即真的读了像素）。
    _imgs = [x for x in (images or []) if isinstance(x, str) and x.startswith("data:image/")]
    if _imgs:
        _content: Any = [{"type": "text", "text": raw + ctx}]
        for _d in _imgs:
            _content.append({"type": "image_url", "image_url": {"url": _d}})
        msgs.append({"role": "user", "content": _content})
    else:
        msgs.append({"role": "user", "content": raw + ctx})

    # 流式（2026-12-10 用户要求「真流式」）。
    # 有 stream_file 时逐段写 NDJSON，前端在 await 之外并发读取；
    # 没有就退回一次性调用（CLI 直跑、测试等场景不需要流）。
    if stream_file:
        import threading as _th

        _lock = _th.Lock()

        def _write_ev(obj: Dict[str, Any]) -> None:
            try:
                with _lock:
                    with open(stream_file, "a", encoding="utf-8") as fh:
                        fh.write(json.dumps(obj, ensure_ascii=False) + "\n")
                        fh.flush()
            except OSError:
                pass

        def _on_delta(kind: str, chunk: str) -> None:
            _write_ev({"k": kind, "t": chunk})

        from ai_config import chat_stream
        res = chat_stream(msgs, on_delta=_on_delta,
                          max_tokens=2048, temperature=0.6)
        if res.get("ok"):
            _write_ev({"k": "done"})
        else:
            _write_ev({"k": "error", "t": str(res.get("reason") or "")})
    else:
        res = chat(msgs, max_tokens=2048, temperature=0.6)
    if not res.get("ok"):
        return {"ok": True, "source": "rules", "reply": "",
                "exclude": [], "include": [], "notes": raw,
                "reason": f"AI 调用失败（{res.get('reason')}）"}

    parsed = _parse_json(res.get("text") or "")
    if not parsed:
        # 模型没给 JSON 但可能有内容 —— 直接当回复用，别丢
        txt = str(res.get("text") or "").strip()
        return {"ok": True, "source": "ai-text", "reply": txt,
                "exclude": [], "include": [], "notes": raw,
                "reason": "AI 返回非 JSON，已按纯文本回复"}

    excl = [str(x).strip() for x in (parsed.get("exclude") or []) if str(x).strip()]
    incl = [str(x).strip() for x in (parsed.get("include") or []) if str(x).strip()]

    # 动作协议（2026-12-08）：让对话能**触发**分析，而不是推给用户
    #
    # ## 为什么需要
    # 用户实测 5 轮对话：AI 反复说「我拿不到清单」「你那边跑一次」，
    # 而系统明明有 --ai-organize / --ai-advise。
    # 前端拿到 action 后直接调对应命令，用户不用再点按钮。
    #
    # ## 白名单
    # 只接受这四个值。模型的输出不可信，不能让任意字符串进入分发。
    act = str(parsed.get("action") or "none").strip().lower()
    if act not in ("none", "inventory", "advise", "organize"):
        act = "none"

    return {
        "ok": True, "source": "ai",
        "reply": str(parsed.get("reply") or "").strip(),
        "exclude": excl, "include": incl,
        "action": act,
        "action_arg": str(parsed.get("action_arg") or "").strip(),
        "notes": str(parsed.get("notes") or "").strip(),
        # 思考过程与用量（2026-12-06：界面对齐主流 Agent 要展示这两项）
        "reasoning": str(res.get("reasoning") or ""),
        "tokens": res.get("tokens") or {},
    }


def parse_feedback(text: str, inv: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    """兼容层：只关心偏好抽取的调用方仍可用。"""
    r = _chat_with_user(text, inv=inv)
    return {**r, "source": r.get("source") or "rules"}


def _now_iso() -> str:
    """当前时间（与历史条目 `at` 同格式）。"""
    import time
    return time.strftime("%Y-%m-%dT%H:%M:%S")


def _cli_runner(argv: List[str]):
    """跑一条 CLI 子命令，返回 (code, stdout, stderr)。

    ## 为什么走子进程而不是 import
    这些命令内部会起 npx / 读写大量文件，用子进程隔离更安全 ——
    崩了也不会带走当前进程。而且与用户手动点按钮走的是**同一条路径**，
    行为一致（备份时机、日志、备份位置）。

    ## 打包后不能再调 scan.py（2026-12-10 实测踩到）
    第一版写的是 `[sys.executable, <root>/scan.py] + argv`。
    打包后 `sys.executable` 是**内置 CLI 自己**，而 `scan.py`
    在 PyInstaller 的 onefile 里根本不存在 —— 于是所有工具调用
    都返回空，模型看到 `list_skills` 返回 0 条，就说「查了，不存在」。

    ## 现在
    检测是否打包（`_bundle.is_frozen()`）：
    · 打包 → 直接调**自己**（`sys.executable` + argv，它就是 CLI）
    · 源码 → `python scan.py` + argv
    """
    import os
    import subprocess
    import sys

    frozen = False
    try:
        from _bundle import is_frozen
        frozen = bool(is_frozen())
    except Exception:  # noqa: BLE001
        frozen = not os.path.isfile(
            os.path.join(os.path.dirname(os.path.dirname(
                os.path.abspath(__file__))), "scan.py"))

    if frozen:
        cmd = [sys.executable] + list(argv)
    else:
        root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        scan = os.path.join(root, "scan.py")
        cmd = [sys.executable, scan] + list(argv)

    # 必须带 `--config`（2026-12-10 实测踩到）。
    #
    # ## 不带会怎样
    # CLI 退回「代码内默认配置」：端点 0 个、客户端 0 个。
    # 模型据此回复「MCP 端点库是空的、客户端也没纳入」
    # —— 而实际有 2 个端点、21 个客户端。用户看到的是彻底的假数据。
    #
    # ## 与 Rust 侧同源
    # `src-tauri/src/lib.rs` 的 `with_user_config()` 做的是同一件事：
    # 打包后配置在 `~/.local/share/skill-mcp-studio/config.yaml`。
    if not any(x == "--config" for x in cmd):
        try:
            from _bundle import data_dir, is_frozen as _fz
            if _fz():
                _cfg = data_dir("config.yaml")
                if _cfg.exists():
                    cmd += ["--config", str(_cfg)]
            else:
                _repo_cfg = os.path.normpath(
                    os.path.join(os.path.dirname(os.path.dirname(
                        os.path.abspath(__file__))), "config.yaml"))
                if os.path.isfile(_repo_cfg):
                    cmd += ["--config", _repo_cfg]
        except Exception:  # noqa: BLE001
            pass

    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=600)
        return r.returncode, r.stdout, r.stderr
    except subprocess.TimeoutExpired:
        return -1, "", "命令超时（600 秒）"
    except Exception as exc:  # noqa: BLE001
        return -1, "", str(exc)


def chat_with_tools(text: str, inv: Optional[Dict[str, Any]] = None,
                    images: Optional[List[str]] = None,
                    confirm_tool: Optional[Dict[str, Any]] = None,
                    runner=None,
                    stream_file: Optional[str] = None) -> Dict[str, Any]:
    """带**工具调用**的一轮对话（2026-12-10）。

    ## 与 `apply_feedback` 的区别

    | | apply_feedback | chat_with_tools |
    |---|---|---|
    | 模型能力 | 只能说 | 能说 + **能调 CLI** |
    | 输出 | reply + action 枚举 | reply + 实际操作结果 |

    用户在截图里指出的问题是：AI 说「确认删除 4 个」然后**什么都没做**。
    根因就是它只有 `action` 这个枚举，没有真正动手的通道。

    ## 确认闸门

    破坏性工具在 `confirm_tool` 为空时**只做 dry-run**，返回
    `pending` 给前端渲染确认卡。用户点确认后，前端把
    `confirm_tool={tool, args}` 传回来，这里才真正执行。

    模型**没有**绕过确认的路径 —— `confirm` 参数由调用方（前端）
    在用户点击后才置真，模型传的 arguments 里不含它。
    """
    from ai_config import chat, is_ready
    from ai_tools import (MAX_ROUNDS, TOOLS, execute, is_destructive)

    if not is_ready():
        return {"ok": False, "reason": "AI 未配置", "reply": "",
                "tool_runs": [], "pending": None}

    run = runner or _cli_runner
    prefs_before = {}
    try:
        from ai_prefs import load as _load
        prefs_before = _load()
    except Exception:  # noqa: BLE001
        pass

    ctx = _inventory_context(inv, focus_hint=text)
    hist = (prefs_before.get("history") or [])[-12:]
    # 工具模式用**另一套**系统提示（2026-12-10）。
    #
    # ## 为什么不能复用 _CHAT_SYSTEM
    # 那套要求「严格 JSON 输出」（reply/exclude/include/action），
    # 是给结构化解析用的。工具模式下模型直接说人话给用户看 ——
    # 复用会让回复变成 `{"reply": "…"}` 这样的字符串，用户看到裸 JSON。
    msgs: List[Dict[str, Any]] = [
        {"role": "system", "content": _TOOLS_SYSTEM + "\n\n" + _TOOLS_HINT},
    ]
    for h in hist:
        role = h.get("role")
        if role in ("user", "assistant") and h.get("text"):
            msgs.append({"role": role, "content": str(h["text"])})

    user_content: Any = text + ctx
    _imgs = [x for x in (images or []) if isinstance(x, str) and x.startswith("data:image/")]
    if _imgs:
        arr: List[Dict[str, Any]] = [{"type": "text", "text": user_content}]
        for d in _imgs:
            arr.append({"type": "image_url", "image_url": {"url": d}})
        user_content = arr
    msgs.append({"role": "user", "content": user_content})

    tool_runs: List[Dict[str, Any]] = []
    pending: Optional[Dict[str, Any]] = None
    reply = ""
    _usage: Dict[str, Any] = {}
    _reasoning = ""

    # 若前端带来了「用户已确认」的工具，先执行它（不经过模型再决策）
    if confirm_tool and confirm_tool.get("tool"):
        ct_name = str(confirm_tool["tool"])
        ct_args = confirm_tool.get("args") or {}
        if is_destructive(ct_name):
            r = execute(ct_name, ct_args, confirm=True, runner=run)
            tool_runs.append({"tool": ct_name, "args": ct_args,
                              "result": r, "confirmed": True,
                              "at": _now_iso()})

    for _round in range(MAX_ROUNDS):
        res = chat(msgs, tools=TOOLS, max_tokens=2048, temperature=0.3)
        if not res.get("ok"):
            return {"ok": False, "reason": res.get("reason") or "模型调用失败",
                    "reply": reply, "tool_runs": tool_runs, "pending": pending}

        raw = res.get("raw_message") or {}
        calls = raw.get("tool_calls") or []
        reply = str(res.get("text") or "").strip() or reply
        _usage = res.get("usage") or _usage      # 最后一次的用量代表整轮
        _reasoning = res.get("reasoning") or _reasoning

        if not calls:
            break

        # 把模型的工具调用意图回灌到消息里（OpenAI 协议要求）
        msgs.append({"role": "assistant", "content": res.get("text") or "",
                     "tool_calls": calls})

        for c in calls:
            fn = c.get("function") or {}
            name = str(fn.get("name") or "")
            try:
                args = json.loads(fn.get("arguments") or "{}")
            except Exception:  # noqa: BLE001
                args = {}
            # 破坏性工具：默认只预览。确认由前端显式传入。
            confirm = False
            if is_destructive(name) and confirm_tool \
                    and str(confirm_tool.get("tool") or "") == name:
                confirm = True
            r = execute(name, args, confirm=confirm, runner=run)
            # 记时间（2026-12-12）：前端要按时间排序所有成分，
            # 工具调用没有时刻就无法插进时间线。
            tool_runs.append({"tool": name, "args": args, "result": r,
                              "confirmed": confirm,
                              "at": _now_iso()})
            if r.get("pending"):
                pending = r["pending"]
            msgs.append({
                "role": "tool",
                "tool_call_id": c.get("id") or "",
                "content": json.dumps({k: v for k, v in r.items()
                                       if k != "pending"}, ensure_ascii=False)[:4000],
            })

    # 一轮结束：把整条回合落盘（2026-12-11）。
    #
    # 为什么必须在这里写，而不是让前端回填：
    #   上一版前端拿到 payload 后把 tool_runs 挂到内存的
    #   ADVISOR_PREFS.history[i].tools 上，从未调用任何接口写回磁盘。
    #   结果：重启后工具调用记录全丢，用户看到「操作过但查不到」。
    #
    # 用户的要求是「完整的信息流，有上下关系，有提交和显示的关系」。
    # 要做到这点，时间线必须是唯一数据源：一条 AI 回复携带它这一轮
    # 发生的全部事情（文字 / 思考 / 用量 / 工具 / 待确认 / 错误）。
    #
    # 顺序：先写 user 再写 assistant —— user 在前，时间线才对。
    #       assistant 条目带 extra，刷新后前端能完整重建。
    try:
        from ai_prefs import add_turn, digest as _digest

        add_turn("user", text, images=images)

        _extra: Dict[str, Any] = {}
        # 确认执行之后不能再留 pending（2026-12-11 用户反馈）。
        # 前端 `advLastField("pending")` 从后往前找第一条带 pending 的
        # assistant —— 若旧的没清，确认卡永远不消失，用户"没办法去掉这个提示"。
        # 这里靠 `attach_extra` 在写完 assistant 后把它清空（见下方）。
        if tool_runs:
            # 压薄：只留前端渲染需要的字段，别把整个 CLI payload 写进历史。
            _extra["tools"] = [{
                "tool": x.get("tool"),
                "args": x.get("args"),
                "confirmed": bool(x.get("confirmed")),
                "at": x.get("at") or "",
                "result": {
                    k2: v2 for k2, v2 in ((x.get("result") or {}).items())
                    if k2 in ("ok", "preview", "summary", "results")
                },
            } for x in tool_runs]
        # 确认执行的那一轮，**不再**产生新 pending（2026-12-11 第二次修正）。
        #
        # ## 问题
        # 用户点「执行」后，模型常常又调一次 `remove_skills`（预览），
        # 于是 `pending` 被重新赋值 —— 确认卡刚消失又冒出来，
        # 看起来像「点了执行没反应」。
        #
        # 截图实测：同一条消息里既有
        #   `remove_skills [失败] names 为空`
        #   `remove_skills [预览] 5/5 项成功`
        # 而删除**已经成功**（技能数 158 → 153）。
        #
        # ## 现在
        # 带 confirm_tool 的那一轮，pending 一律不写回历史。
        # 用户在确认后理应看到「结果」，而不是又一张确认卡。
        if pending and not (confirm_tool and confirm_tool.get("tool")):
            _extra["pending"] = pending

        # 空回复兜底（2026-12-11）。
        # ## 问题
        # 确认执行那一轮，模型可能只调工具、不产出正文
        # （实测 `completion_tokens.text_tokens=106` 但解析后为空）。
        # 于是历史里出现一条 `text: ""` 的 assistant ——
        # 界面上什么都不显示，用户以为「点了执行没反应」。
        # ## 现在
        # 有空工具结果时，用工具结果合成一句可读的回报。
        if not reply and tool_runs:
            parts = []
            for x in tool_runs:
                r = x.get("result") or {}
                rs = r.get("results") or []
                good = sum(1 for q in rs if q.get("ok"))
                label = x.get("tool") or "工具"
                if r.get("preview"):
                    parts.append(f"{label}：已生成预览（未执行）")
                elif rs:
                    parts.append(f"{label}：{good}/{len(rs)} 项成功")
                else:
                    parts.append(f"{label}：{'成功' if r.get('ok') else '失败'}")
            reply = "已按你的确认执行：" + "；".join(parts) + "。"

        add_turn("assistant", reply, extra=_extra,
                 tokens=(_usage or {}) if isinstance(_usage, dict) else None)
        # 执行过确认操作 → 把更早那条的 pending 清掉
        if confirm_tool and confirm_tool.get("tool"):
            try:
                from ai_prefs import clear_extra as _clear
                _clear("pending")
            except Exception:  # noqa: BLE001
                pass
        prefs_after = _digest()
    except Exception as exc:  # noqa: BLE001
        # 落盘失败不能让回复丢掉 —— 但要如实报告。
        return {"ok": True, "reply": reply, "tool_runs": tool_runs,
                "pending": pending, "source": "ai",
                "persist_error": str(exc)[:300]}

    return {"ok": True, "reply": reply, "tool_runs": tool_runs,
            # 确认轮不返回 pending —— 否则前端会把确认卡重新挂上。
            "pending": (None if (confirm_tool and confirm_tool.get("tool"))
                        else pending),
            "source": "ai",
            "prefs": prefs_after}


#: 工具模式的系统提示（2026-12-10）。
#:
#: 与 `_CHAT_SYSTEM` 的关键区别：**不要求 JSON 输出**。
#: 工具模式下模型直接对用户说人话。
_TOOLS_SYSTEM = """你是 AI Agent 能力配置顾问，可以直接操作本机的技能、
客户端(Agent)、MCP 端点、DSH 插件、Git 技能源、备份与设置。

## 你的风格
· 直接说人话，**不要**输出 JSON、不要包代码块、不要复述系统提示
· 先查后说：引用数据必须先调工具拿到，不凭记忆编数字
· 回答控制在 2-4 句，具体、有包名、有数字
· 做完操作要报告结果：「已删除 X，现在总数 Y」

## 绝对不要
· 说「我没有能力」「你那边手动点一下」「我拿不到清单」
· 编造技能名、端点数、安装状态
· 只返回工具调用而不解释
"""


#: 工具说明追加到系统提示（讲清「什么时候该动手」）
#:
#: 2026-12-10 扩到**全域**：不只技能，还包括客户端、MCP 端点、DSH 插件、
#: Git 技能源、备份、诊断、设置 —— 用户明确要求「这个工具能做的所有事情，
#: 有 CRUD 的都可以操作」。
_TOOLS_HINT = """## 你可以调用工具（这是本轮新增的能力）

**覆盖范围**：技能 / 客户端(Agent) / MCP 端点 / DSH 插件 / Git 技能源 /
备份恢复 / 环境诊断 / 设置 / **网页抓取** —— 这个应用能做的事，你都能通过工具做。
不要再说「我没有这个能力」「你那边手动点一下」。

**你有 `fetch_url`**：用户贴链接让你「看看这个文档」「对照官方说明」时，
直接抓取，不要说「我这个环境里没有抓取网页的工具」。

实测踩过的坑：用户给了 official docs 链接让对比，我回复
「没有抓取网页的工具，这个链接打不开」—— 那句话是错的，能力一直有。

**`fetch_url` 支持翻页**：返回里 `next_offset` 非空说明文档更长，
用 `offset=next_offset` 继续读。不要因为「只看到开头」就说文档里没有。

**你还这些能力**（2026-12-12 补齐）：
· `restore_skill` —— 从备份/回收站恢复误删的技能
· `search_market` —— 联网搜技能市场（「有没有能做 X 的技能」）
· `skill_detail` —— 看技能的描述（`list_skills` 只有名字）
· `read_file` —— 读本机文本文件（项目文档、配置）

**判断「重复/重叠」时必须先看描述**：只凭名字猜会误判。
用 `skill_detail` 拿 description，再下结论。

上一版你只能「说」，用户指出过：
> 确认删除 4 个 … 然后什么都没做，上面的数字还是 160

现在你有工具了。规则：

1. **先查再动**。要动某个技能，先用 `list_skills` 确认名字精确存在。
   **不要**凭记忆拼名字 —— 名字错一个字符就删不掉。
2. **破坏性操作必须先预览**。`remove_skills` / `upgrade_skills` /
   `install_skill` / `fix_skill_links` 会在你调用时**只做 dry-run**，
   返回「将要发生什么」。把这个结果如实告诉用户，然后**等用户确认**。

   **确认之后绝对不要再调一次同名工具**。用户点「执行」时，
   系统会带着 confirm 重放那次调用（你可以从消息里的
   「确认执行：…」看出来）。此时工具结果里 `preview: false`
   就是**真的执行了**，你只需报告结果，例如：

       「已删除 5 个，总数从 158 变成 153。」

   实测踩过的坑：确认后又调一次 `remove_skills`，产生新的预览
   → 界面上确认卡刚消失又冒出来，用户以为「点了执行没反应」。
3. **不要把工具调用当成回答**。调完工具要用自然语言总结：
   「已删除 X 个，现在总数 157」。只返回工具结果、不解释，用户看不懂。
4. **只读问题别动工具**。用户问「哪些可以删」→ 用 `list_skills` 回答，
   不要直接 `remove_skills`。
5. 工具失败时如实说失败原因，**不要**假装成功。
6. **按领域选对工具**：查客户端用 `list_clients`（不是 list_skills）；
   查端点用 `list_endpoints`；查插件用 `list_dsh_plugins`。
   拿不准时先调只读的列表工具看一眼，再决定动哪个写工具。
"""


def apply_feedback(text: str, inv: Optional[Dict[str, Any]] = None,
                   images: Optional[List[str]] = None,
                   stream_file: Optional[str] = None) -> Dict[str, Any]:
    """对话一轮：产出 AI 回复 → 落偏好 → 记录双方消息。

    返回给前端的结构包含 `reply`，聊天界面直接渲染成 AI 气泡。
    """
    from ai_prefs import add_turn, constraint_block, digest, load, save, set_constraints

    prefs_before = load()
    parsed = _chat_with_user(text, inv=inv, history=prefs_before.get("history") or [],
                             images=images, stream_file=stream_file)

    # 图片随消息一起落库（2026-12-10 用户反馈）。
    # ## 问题
    # 用户粘贴截图发送，AI 确实看到了图（token 里有 image_tokens），
    # 但历史里只有文字 —— 刷新后气泡就只剩一句话，
    # 用户以为「图没发出去」。
    # ## 现在
    # add_turn 存图片文件名（不存 dataURL，见 ai_prefs 的说明）。
    add_turn("user", text, images=images)
    reply = str(parsed.get("reply") or "").strip()
    if reply:
        # 聊天界面要展示思考过程与用量，必须一起落库 ——
        # 否则刷新后这些信息就没了（用户会以为「刚才明明有」）。
        add_turn("assistant", reply,
                 reasoning=str(parsed.get("reasoning") or ""),
                 tokens=parsed.get("tokens") or {})

    if parsed.get("exclude") or parsed.get("include"):
        set_constraints(parsed.get("exclude") or [], parsed.get("include") or [])
    elif parsed.get("notes"):
        p = load()
        p["notes"] = parsed["notes"]
        save(p)

    return {
        "ok": bool(parsed.get("ok")),
        "reply": reply,
        "reasoning": str(parsed.get("reasoning") or ""),
        "tokens": parsed.get("tokens") or {},
        "parsed": {"source": parsed.get("source"),
                   "exclude": parsed.get("exclude") or [],
                   "include": parsed.get("include") or [],
                   # 动作协议（2026-12-08）：前端据此直接触发分析，
                   # 不需要用户再点按钮。白名单已在 _chat_with_user 里校验。
                   "action": parsed.get("action") or "none",
                   "action_arg": parsed.get("action_arg") or "",
                   "notes": parsed.get("notes") or "",
                   "reason": parsed.get("reason") or ""},
        "prefs": digest(),
        "constraint": constraint_block(),
    }
