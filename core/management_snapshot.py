"""Management snapshot (stage-5 P5): one JSON payload for the three-panel GUI.

The stage-2 ``--all-profiles`` snapshot stays as the audit-matrix contract (the
GUI/CLI consistency gate depends on it).  This module builds a **management**
payload shaped for the three panels the user asked for:

- ``agents``   — every IDE/Agent (installed evidence + config correctness);
- ``skills``   — skill inventory + per-client unified/individual link form;
- ``mcp``      — endpoint library + per-client attachment + per-client inventory.

It only reuses read-only engine surfaces (``run_scan``, ``check_agents``,
``endpoint_library``, ``mcp_inventory``, ``skill_state``), so building it never
writes anything.
"""

from __future__ import annotations

import os
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from typing import Any, Dict, List

from combined_checker import check_agents, result_ok
from config_backups import list_config_backups
from endpoint_library import endpoint_entries, resolve_client_attach, validate_attachment
from mcp_entry_risk import is_high_risk_entry
from mcp_inventory import attachment_consistency, inventory_client
from profile_loader import load_profile, list_profiles
from scanner import run_scan
from tool_registry import (
    _abbreviate_home,
    detect_installation,
    normalized_name,
    read_app_versions,
    read_cli_versions,
)
from tool_registry import effective_tools as _tool_registry_effective_tools
from hooks_inventory import inventory_for_tool


def _drift_payload(config_path: str, missing: List[str]) -> Dict[str, Any]:
    """DATA-8: 识别「被外部工具改写」（漂移），与「尚未应用」区分。

    ``~/.codex/config.toml`` 这类文件是**多写者竞争**的：CC Switch 切换通道、
    Codex 应用升级都会重写整份文件，而它们的模板里通常不含用户自建的 MCP 条目，
    于是刚修好的端点会被静默抹掉（实测：修复后 34 秒即被写回旧状态）。

    判据只用一个客观事实：``<config>.bak-*`` 兄弟备份是**本工具写入前**留下的，
    所以只要存在备份、而期望的端点又不见了，就说明写入确实成功过、之后被别的
    程序改掉了。从未写入（无备份）只是「尚未应用」，不报漂移——避免把两件事
    混为一谈。返回证据（丢失项 + 最近备份）而非断言，措辞用「疑似」。
    """
    if not missing:
        return {"suspected": False, "lost": [], "backup_count": 0,
                "last_backup": "", "last_backup_at": ""}
    try:
        backups = list_config_backups(config_path) if config_path else []
    except OSError:
        backups = []
    if not backups:
        return {"suspected": False, "lost": [], "backup_count": 0,
                "last_backup": "", "last_backup_at": ""}
    newest = backups[0]
    return {
        "suspected": True,
        "lost": sorted(missing),
        "backup_count": len(backups),
        "last_backup": _abbreviate_home(newest["path"], os.path.expanduser("~")),
        "last_backup_at": newest["mtime_text"],
    }


def _client_skills_paths(tool: Dict[str, Any], scan_result: Dict[str, Any]) -> List[str]:
    """Skills paths for one client (expanded), from the skills scan rows."""
    wanted = normalized_name(tool.get("name", ""))
    return [
        row.get("expanded_path", "")
        for row in scan_result.get("results", [])
        if normalized_name(row.get("tool_name", "")) == wanted and row.get("expanded_path")
    ]


def _client_skill_stats(tool: Dict[str, Any], scan_result: Dict[str, Any], unified_dir: str) -> Dict[str, Any]:
    wanted = normalized_name(tool.get("name", ""))
    rows = [
        row for row in scan_result.get("results", [])
        if normalized_name(row.get("tool_name", "")) == wanted
    ]
    statuses = [row.get("status", "") for row in rows]
    compliant = bool(rows) and all(s == "correct" for s in statuses)
    link_form = "n/a"
    if rows and rows[0].get("expanded_path") and unified_dir:
        from skill_state import skill_link_form

        forms = {
            skill_link_form(row["expanded_path"], unified_dir)
            for row in rows
            if row.get("expanded_path")
        }
        link_form = "mixed" if len(forms) > 1 else (next(iter(forms)) if forms else "n/a")
    home = os.path.expanduser("~")

    # INFO-1: per-client skill facts for the GUI (dir found / enabled count /
    # total).  Shares read_skill_states with the skills panel so the card never
    # disagrees with the L5 matrix.  Best-effort: any failure degrades to empty
    # counts rather than sinking the snapshot.
    dir_found = False
    enabled_count = 0
    skills_total = 0
    try:
        from skill_state import read_skill_states

        states: Dict[str, str] = {}
        for row in rows:
            ep = row.get("expanded_path") or ""
            if not ep:
                continue
            p = os.path.expanduser(ep)
            if os.path.isdir(p) or os.path.islink(p):
                dir_found = True
                for skill, state in read_skill_states(p, unified_dir).items():
                    if state == "enabled" or skill not in states:
                        states[skill] = state
        enabled_count = sum(1 for v in states.values() if v == "enabled")
        skills_total = len(states)
    except (OSError, ValueError):
        # D-9: 技能状态读取失败按「无状态信息」降级，不再裸吞任意异常。
        pass
    return {
        "skills_compliant": compliant,
        "skill_link_form": link_form,
        "skills_dir_found": dir_found,
        "skills_enabled_count": enabled_count,
        "skills_total": skills_total,
        "skills_paths": [row.get("path", "") for row in rows],
        "expanded_paths": [_abbreviate_home(row.get("expanded_path", ""), home) for row in rows],
    }


def _agent_entry(tool: Dict[str, Any], config: Dict[str, Any], scan_result: Dict[str, Any], unified_dir: str) -> Dict[str, Any]:
    install = detect_installation(tool)
    app_versions = read_app_versions(install["app_paths"])
    cli_versions = read_cli_versions(install["cli_paths"])
    skill_stats = _client_skill_stats(tool, scan_result, unified_dir)
    # B1 fix: skills_compliant must be gated by installed — an uninstalled
    # client may still have residual root symlinks producing scan rows with
    # status 'correct', but it is NOT compliant because it is not installed.
    # The exit-code path (result_ok) already gates on installed; this keeps
    # the management payload (and thus the GUI) consistent with that gate.
    skill_stats["skills_compliant"] = bool(install["installed"]) and skill_stats["skills_compliant"]
    # UI-4 fix: type falls back to infer_tool_type(name) when the registry
    # entry omits it (the tools registry has no type on most entries).
    tool_type = tool.get("type", "") or ""
    if not tool_type:
        try:
            from scanner import infer_tool_type

            tool_type = infer_tool_type(tool.get("name", ""))
        except Exception:
            tool_type = ""
    # DATA-4: per-client attach provenance — distinguish "explicitly declared"
    # from "defaulted to all endpoints" so the UI can label it.  The presence of
    # an ``mcp_attach`` field (post-overlay merge, so client_mcp_attach overlay
    # counts as explicit too) is the authoritative signal; absence = default-all.
    resolved_attach = resolve_client_attach(tool, config)
    has_explicit = bool(tool.get("mcp_attach"))
    hooks_inv = inventory_for_tool(tool, config)
    return {
        "name": tool.get("name", "Unknown"),
        "type": tool_type,
        "installed": install["installed"],
        "install_state": install["install_state"],
        "install_evidence": install["evidence"],
        # 三类已解析安装证据路径（app bundle / cli 命令 / config 文件）供 UI 展示
        "app_paths": install["app_paths"],
        "app_versions": app_versions,
        "cli_paths": install["cli_paths"],
        "cli_versions": cli_versions,
        "config_paths": install["config_paths"],
        # 客户端 MCP 配置文件路径（与 install 证据的 config_paths 区分）
        "mcp_config_path": tool.get("config_path", ""),
        # Hook 管理域（参照 mcp 系列字段命名）：inventory_for_tool 从
        # config["hooks"]["clients"] 读取，产出 hooks 状态与清单。
        "hooks_config_path": hooks_inv["hooks_config_path"],
        "hooks_configured": hooks_inv["hooks_configured"],
        "hook_events": hooks_inv["hook_events"],
        "hooks_fix_supported": hooks_inv["hooks_fix_supported"],
        "hooks_inventory": hooks_inv["hooks_inventory"],
        "missing_key_events": hooks_inv.get("missing_key_events", []),
        # Hook 能力域（2026-10-12）：供「IDE / Agent → 详情 → Hook 配置」展示该客户端
        # 支持哪些事件、配置落在哪些分层作用域（user/project/local）。写入校验同源。
        "hooks_scopes": hooks_inv.get("hooks_scopes", []),
        "hooks_supported_events": hooks_inv.get("hooks_supported_events", []),
        "hooks_event_format": hooks_inv.get("hooks_event_format", ""),
        "aliases": tool.get("aliases", []) or [],
        "mcp_attach": resolved_attach,
        "has_explicit_attach": has_explicit,
        "fix_supported": tool.get("fix_supported", True),
        # FEAT-6: 非 IDE/Agent 客户端（如 CC Switch 这类配置/工具管理器）。它们是
        # 技能挂载点而非客户端，故只在技能审计里可见；UI 据此把它们排除在
        # IDE/Agent 列表与统计之外（否则一个「配置工具」会被算成一个 Agent）。
        "is_agent": not bool(tool.get("non_agent")),
        **skill_stats,
    }


def effective_tools(config: Dict[str, Any]) -> List[Dict[str, Any]]:
    """registry ∪ tools registry ∪ discovered(持久化) 去重合并（见 tool_registry.effective_tools）。"""
    return _effective_tools(config)


def _effective_tools(config: Dict[str, Any]) -> List[Dict[str, Any]]:
    return _tool_registry_effective_tools(config)


def _mcp_inventory_payload(entries: List[Any], tool: Dict[str, Any]) -> List[Dict[str, Any]]:
    """inventory 条目载荷；每条附带高风险判定，供 GUI 分级确认。"""
    payload: List[Dict[str, Any]] = []
    for entry in entries:
        high, reason = is_high_risk_entry(
            {"key": entry.key, "command": entry.command, "args": list(entry.args)}, tool
        )
        payload.append(
            {
                "key": entry.key,
                "url": entry.url,
                "command": entry.command,
                "classification": entry.classification,
                "endpoint_key": entry.endpoint_key,
                "high_risk": high,
                "risk_reason": reason,
            }
        )
    return payload


# --- 局部刷新：`--only` 的块名与依赖关系 -----------------------------------
#
# 用户要求：任何操作与「重新刷新整份审计」没有必然联系；操作之后只刷新
# **该操作所产生的内容**即可。本快照据此支持按块构建。
#
# 依赖事实（决定了哪些块能真正省时间）：
#   * ``endpoints`` —— ``endpoint_entries(config)``，**纯配置读取**，不依赖
#     ``run_scan``。这是唯一能完全跳过技能扫描的块，也是最常用的那个：
#     端点增删改之后要刷新的恰恰就是端点库本身。
#   * ``agents`` / ``skills`` / ``mainstream`` / ``mcp`` / ``settings`` ——
#     数据来源都是 ``run_scan`` 的结果（agent 的 ``skills_compliant``、面板的
#     技能状态、``mcp.endpoint_status`` 里每个 profile 的审计结论都建立在扫描
#     结果之上），因此**跳不掉扫描**，只能少构建、少传输。
_ONLY_BLOCKS = frozenset({"endpoints", "mcp", "agents", "skills", "mainstream", "settings"})
_ONLY_NO_SCAN = frozenset({"endpoints"})


def parse_only(raw: Any) -> "frozenset[str] | None":
    """把 ``--only`` 的取值规范成块名集合；``None``/空 → ``None``（全量）。

    逗号分隔字符串或任意可迭代都可接受。块名拼错时**显式报错**而不是静默
    忽略——静默忽略会让调用方以为「只刷新了那一块」，实际却什么都没刷新。
    """
    if raw is None:
        return None
    items = raw.split(",") if isinstance(raw, str) else [str(x) for x in raw]
    names = [s.strip() for s in items if s and s.strip()]
    if not names:
        return None
    unknown = sorted(set(names) - _ONLY_BLOCKS)
    if unknown:
        raise ValueError(
            "未知的 --only 块名: " + ", ".join(unknown)
            + "（可用: " + ", ".join(sorted(_ONLY_BLOCKS)) + "）"
        )
    return frozenset(names)


def build_management_snapshot(
    config: Dict[str, Any],
    config_path: str = "",
    *,
    live_probe: bool = False,
    auto_discover: bool | None = None,
    only: Any = None,
) -> Dict[str, Any]:
    """Assemble the three-panel management payload (read-only).

    ``live_probe`` 默认 **False**（v0.24.0 复审后修正，用户明确要求）：
    管理面板的审计只回答「**配置是否正确**」。端点是否可达属运行时状态，
    由**独立的连通性检查入口**（MCP 模块，手动触发）负责，不在本快照里跑，
    也不参与本快照的 ``ok`` 结论与页面颜色。

    这样做的直接收益：一台配置合法但当前不可达的端点（例如内网
    ``k8s.example.com``）不会再让审计显示异常，刷新也不会再为它等待超时。
    """
    validate_attachment(config)
    only_set = parse_only(only)
    # 只有 ``endpoints`` 一块能绕开技能扫描（它就是 endpoint_entries(config)）。
    # 其余块的数据来源都是扫描结果，跳过扫描会得到错误的空数据，而不是「更快」。
    _need_scan = only_set is None or bool(only_set - _ONLY_NO_SCAN)
    if _need_scan:
        try:
            scan_result = run_scan(config_path=config_path or None, auto_discover=auto_discover)
        except Exception:
            scan_result = {"unified_dir": config.get("unified_skills_dir", "~/.skills"), "results": [], "summary": {}}
    else:
        # 免扫描路径：给一个最小骨架，让后续只构建 endpoints 的分支正常运行。
        scan_result = {"unified_dir": config.get("unified_skills_dir", "~/.skills"), "results": [], "summary": {}}
    unified_dir = scan_result.get("unified_dir", config.get("unified_skills_dir", "~/.skills"))

    # --- agents: registry ∪ tools registry ∪ discovered, install + config correctness ---
    agents: List[Dict[str, Any]] = []
    for tool in _effective_tools(config):
        agents.append(_agent_entry(tool, config, scan_result, unified_dir))

    # 类型排序：AI Agent → AI IDE → IDE Plugin → 其他（未标注/未知类型排末尾），
    # 同类内按名称字母序稳定排序，与前端 dashboard 的展示顺序一致。
    _type_order = ("AI Agent", "AI IDE", "IDE Plugin")

    def _type_sort_key(a: Dict[str, Any]):
        t = a.get("type") or ""
        rank = _type_order.index(t) if t in _type_order else len(_type_order)
        return (rank, (a.get("name") or "").lower())

    agents.sort(key=_type_sort_key)

    # FEAT-4: auto-discovered new clients (visible so the user can act on them)
    discovered_candidates = [
        {"name": t.get("name", ""), "type": t.get("type", ""), "skills_paths": t.get("skills_paths", [])}
        for t in (scan_result.get("new_tools") or [])
        if isinstance(t, dict)
    ]

    # --- skills: repo inventory + unified dir + per-client enable matrix (FEAT-5) ---
    skills_error = None
    try:
        from skill_state import repo_skill_names, read_skill_states, read_skill_meta, read_nested_meta, scan_skill_nesting

        skills = repo_skill_names(unified_dir)
        skill_meta = read_skill_meta(unified_dir, skills)
        skill_nesting = scan_skill_nesting(unified_dir)
        nested_meta = read_nested_meta(unified_dir, skill_nesting)
        # v0.31.0：合并 lock 的 updatedAt 进 skill_meta（版本列无 version 时
        # 显示最后更新时间——用户需求「对于没有版本的请显示最后的更新时间」）。
        # best-effort：lock 读不到/条目缺失不影响快照。
        try:
            from skill_market import list_installed as _li
            for row in (_li().get("installed") or []):
                name = row.get("name")
                if name and name in skill_meta and row.get("updated_at"):
                    skill_meta[name]["updated_at"] = row["updated_at"]
        except Exception:
            pass
    except (ImportError, OSError, ValueError, TypeError) as exc:
        # 此前是裸 `except Exception` + 静默降级：四步共用一个兜底，失败即返回
        # 「统一库 0 个技能」而 status 照常 —— 前端无法区分「空库」与「读取失败」。
        # 现在收窄捕获范围并记录原因，由 skills_error 字段透出。
        skills = []
        skill_meta = {}
        skill_nesting = {}
        nested_meta = {}
        skills_error = f"{type(exc).__name__}: {exc}"
    # FEAT-5: per-skill × per-client enable matrix so the GUI can render it
    clients_states: List[Dict[str, Any]] = []
    sorted_skills = sorted(skills)
    for tool in _effective_tools(config):
        if not isinstance(tool, dict) or not tool.get("name"):
            continue
        # FEAT-7: 非 IDE/Agent 的客户端（non_agent，如 CC Switch）不进本面板。
        # 它是技能的**管理/安装者**而非消费方，列在这里会让「技能面板 7 个 vs
        # IDE/Agent 表 6 个」自相矛盾——同一个界面里两个数字对不上，用户无从判断
        # 该信哪个。两处口径统一为「本机安装的 IDE/Agent」，此面板不再列它。
        # 仅影响本面板的渲染数据：技能**审计**（combined_checker 遍历
        # scan_result.results 的 managed_names）不经此路径，故 CC Switch 的技能
        # 合规检查照常进行，监督能力不受影响。
        if tool.get("non_agent"):
            continue
        # 一致性门控：skills 面板只保留「本机扫描到」的客户端（installed /
        # config_only），与 home 列表的 install_state!=="none" 判定对齐。未安装
        # 但残留 skills 目录(symlink)的客户端（如已卸载的 TRAE）不应出现——
        # 否则会把这些幽灵客户端误标为「启用了全部技能」。
        if detect_installation(tool)["install_state"] == "none":
            continue
        # 用扫描结果里的实际 skills 路径，而非 tool.get("skills_paths")：同一
        # 客户端可能同时出现在 mcp_tools 段（只有 config_path）和 tools 段
        # （只有 skills_paths），去重后 tool 是 mcp_tools 条目、缺失 skills_paths，
        # 直接取字段会漏掉这些有 skills 挂载的客户端。
        paths = _client_skills_paths(tool, scan_result)
        if not paths:
            continue
        client_dir = os.path.expanduser(paths[0])
        try:
            states = read_skill_states(client_dir, unified_dir)
        except Exception:
            states = {}
        # only keep clients whose path exists, to avoid noise
        if os.path.isdir(client_dir):
            clients_states.append({
                "name": tool["name"],
                "states": {s: states.get(s, "not_in_repo") for s in sorted_skills},
            })
    skills_panel = {
        "unified_dir": unified_dir,
        "skills": sorted_skills,
        "skills_error": skills_error,
        "skill_count": len(sorted_skills),
        "clients_states": clients_states,
        "skill_meta": skill_meta,
        "skill_nesting": skill_nesting,
        "nested_meta": nested_meta,
    }

    # --- mcp: endpoint library + per-client attachment + per-client inventory ---
    # 快照会被前端渲染：明文凭据一律脱敏（auth_mode 引用见 auth_secret）。
    endpoints = endpoint_entries(config, mask_secrets=True)
    profile_legacy: set = set()
    for entry in endpoints:
        for ln in entry.get("legacy_names", []) or []:
            profile_legacy.add(ln)

    mcp_clients: List[Dict[str, Any]] = []
    for tool in _effective_tools(config):
        if not isinstance(tool, dict) or not tool.get("name"):
            continue
        # FEAT-6: 非 IDE/Agent 管理器（CC Switch）不进 MCP 面板——它不消费 MCP，
        # 而是把 MCP 注入别的客户端。留在这里会被渲染成一行「不支持 MCP」，
        # 那是在暗示一个它并不扮演的角色。
        if tool.get("non_agent"):
            continue
        # 一致性门控：mcp 面板与 home / skills 面板对齐，只保留本机扫描到的
        # 客户端（installed / config_only），跳过未安装（none）的幽灵客户端。
        if detect_installation(tool)["install_state"] == "none":
            continue
        legacy = sorted(profile_legacy | set(tool.get("legacy_names", []) or []))
        entries = inventory_client(
            tool,
            endpoint_entries=endpoints,
            legacy_names=legacy,
            # 统一端点 key：让用 unified_name 别名写入的条目也能关联回它的端点，
            # 否则该条目没有 endpoint_key，会被 attachment 审计误判为「未挂载」。
            canonical_endpoint_key=config.get("active_profile"),
        )
        # 排序：已挂载(attached) 在上，旧通道(legacy) 次之，未纳管(unmanaged) 沉底。
        # 稳定排序保持同类目下的原始顺序。
        _cls_rank = {"attached": 0, "legacy": 1, "unmanaged": 2}
        entries = sorted(entries, key=lambda e: _cls_rank.get(e.classification, 2))
        # DATA-7: 区分「不支持 MCP」与「缺失」。注册表未声明 mcp_config_path 的
        # 客户端（如 ima.copilot）根本没有 MCP 能力，不适用「期望挂载」这一概念。
        # 此前仍按默认「全部端点」给它套上期望，于是被判成「声明要挂却没挂」的
        # 异常——把能力缺失误报成故障。不支持时期望置空，缺失自然为空。
        supports_mcp = bool(tool.get("config_path"))
        expected_attach = resolve_client_attach(tool, config) if supports_mcp else []
        consistency = attachment_consistency(entries, expected_attach)
        mcp_clients.append({
            "name": tool.get("name", "Unknown"),
            "mcp_attach": expected_attach,
            # 显式声明 vs 默认「全部端点」——UI 据此标注来源
            "has_explicit_attach": bool(tool.get("mcp_attach")),
            # 该客户端是否具备 MCP 能力（未声明 mcp_config_path 即不支持）
            "supports_mcp": supports_mcp,
            # 期望 / 实际 / 缺失(异常) / 未声明
            "observed_attach": consistency["observed"],
            "missing_attach": consistency["missing"],
            "undeclared_attach": consistency["undeclared"],
            # DATA-5:透传 MCP 配置定位字段，供 UI 展示与未来编辑入口
            "config_path": tool.get("config_path", ""),
            "format": tool.get("format", "json"),
            "mcp_key_path": tool.get("mcp_key_path", ["mcpServers"]),
            "inventory": _mcp_inventory_payload(entries, tool),
            # DATA-8: 被外部工具改写（漂移）的客观证据，供 UI 提示 + 一键回流
            "drift": _drift_payload(tool.get("config_path", ""), consistency["missing"]),
        })

    # --- per-endpoint audit conclusion (reusing check_agents) ---
    #
    # 并发执行（round 36）：每个端点的探活是**纯等待**，而 `transport.probe` 的
    # 默认超时是 8s 的**单一 deadline 预算**（spawn + initialize + tools/list 共用）。
    # 实测：2 个端点里 `K8s` 完全不可达 → 每次坐满 8s 超时；串行时这段是
    # 8s × N 的累加（总 23.3s、其中 user+sys 仅 10.7s，六成是阻塞）。
    # 端点之间**互不依赖**，因此并发不改变任何语义：每个端点仍保有完整 8s 预算，
    # 只是同时进行。串行 N×8s → 并发 ≈ max(8s)。
    #
    # `ex.map` 按输入顺序返回，故 `endpoint_status` 的键序与串行版**逐一致**，
    # 下游（GUI/CLI 一致性门禁、快照比对）不受影响。
    #
    # 只读性：`check_agents` 无模块级可变状态（写入都发生在每次调用新建的
    # record/states/summary 上），`config`/`scan_result` 在本轮只被读取，
    # 因此多线程安全。
    profile_keys = list(list_profiles(config))

    def _audit_endpoint(key: str) -> "tuple[str, Dict[str, Any]]":
        try:
            bundle = load_profile(config, key, config_path=config_path or None)
            result = check_agents(
                config, scan_result, live_probe=live_probe, profile=bundle["profile"], endpoint_key=key
            )
            return key, {
                "endpoint": result.get("endpoint", ""),
                "ok": result_ok(result),
                "probe": result.get("probe", {}),
                "summary": result.get("summary", {}),
                "records": result.get("records", []),
            }
        except Exception as exc:  # per-endpoint failure must not sink the whole snapshot
            # DATA-3: keep probe schema uniform — exception branch fills the
            # same fields as the normal branch so UI does not branch on shape.
            return key, {
                "endpoint": "",
                "ok": False,
                "probe": {"initialize_ok": False, "tools_list_ok": False, "tool_names": [], "error": str(exc)},
                "summary": {},
                "records": [],
            }

    endpoint_status: Dict[str, Dict[str, Any]] = {}
    if profile_keys:
        # 上限 8 并发：够覆盖常见端点数量，又不会因为端点很多时一次性打爆
        # 文件描述符/远端限流（探活含子进程与 socket 两类资源）。
        max_workers = min(len(profile_keys), 8)
        with ThreadPoolExecutor(max_workers=max_workers) as pool:
            for key, payload in pool.map(_audit_endpoint, profile_keys):
                endpoint_status[key] = payload

    # --- mainstream registry (for the unified add panel): name + registered? ---
    registered_names: set = {
        "".join(c for c in str(t["name"]).lower() if c.isalnum())
        for t in _effective_tools(config)
        if isinstance(t, dict) and t.get("name")
    }
    mainstream_tools = []
    try:
        from mainstream_registry import register_mainstream_tools

        mainstream_list = register_mainstream_tools()
        for mt in mainstream_list:
            inst = detect_installation(mt)
            norm = "".join(c for c in mt["name"].lower() if c.isalnum())
            hooks_inv = inventory_for_tool(mt, config)
            # 复用 _agent_entry：设置页的 IDE/Agent 卡片要在**卡片上**直接显示
            # 「详情里那些内容」（2026-10-12 用户要求）—— Skills/MCP 摘要必须与
            # agents 面板同源，否则两处口径会漂移。原先卡片只有 APP/CLI/CONFIG。
            _extra = _agent_entry(mt, config, scan_result, unified_dir)
            mainstream_tools.append({
                "name": mt["name"],
                "type": mt.get("type", ""),
                "aliases": mt.get("aliases", []),
                "app_bundles": (mt.get("install") or {}).get("app_bundles", []),
                "commands": (mt.get("install") or {}).get("commands", []),
                "config_paths": (mt.get("install") or {}).get("config_paths", []),
                "skills_paths": mt.get("skills_paths", []),
                "config_path": mt.get("config_path", ""),
                "scan_dir": mt.get("scan_dir", ""),
                "format": mt.get("format", "json"),
                "mcp_key_path": mt.get("mcp_key_path", ["mcpServers"]),
                "registered": norm in registered_names,
                "installed": bool(inst["installed"]),
                "install_state": inst["install_state"],
                # Hook 管理域（与 agents 块对齐）
                "hooks_config_path": hooks_inv["hooks_config_path"],
                "hooks_configured": hooks_inv["hooks_configured"],
                "hook_events": hooks_inv["hook_events"],
                "hooks_fix_supported": hooks_inv["hooks_fix_supported"],
                "hooks_inventory": hooks_inv["hooks_inventory"],
                "missing_key_events": hooks_inv.get("missing_key_events", []),
                "hooks_scopes": hooks_inv.get("hooks_scopes", []),
                "hooks_supported_events": hooks_inv.get("hooks_supported_events", []),
                "hooks_event_format": hooks_inv.get("hooks_event_format", ""),
                # Skills / MCP 摘要域：供设置页卡片直接展示（不必点开「详情」）
                "skills_dir_found": _extra.get("skills_dir_found", False),
                "skills_total": _extra.get("skills_total", 0),
                "skills_enabled_count": _extra.get("skills_enabled_count", 0),
                "mcp_config_path": _extra.get("mcp_config_path", ""),
                "mcp_attach": _extra.get("mcp_attach", []),
                "has_explicit_attach": _extra.get("has_explicit_attach", False),
            })
    except Exception:
        mainstream_tools = []

    # --- settings: 只读设置快照（供「设置」页三分区展示）+ 关于版本 ---
    import platform as _platform_mod

    _sys = _platform_mod.system().lower()
    if _sys == "darwin":
        _platform_label = "macOS"
        _default_scan = ["~/.config/*/skills", "~/.*/skills", "~/.config/*/agent/skills"]
    elif _sys == "linux":
        _platform_label = "Linux"
        _default_scan = ["~/.config/*/skills", "~/.*/skills", "~/.config/*/agent/skills"]
    elif _sys == "windows":
        _platform_label = "Windows"
        _default_scan = ["%APPDATA%\\*\\skills", "%USERPROFILE%\\.*\\skills"]
    else:
        _platform_label = _sys
        _default_scan = ["~/.config/*/skills", "~/.*/skills"]

    # Hook 事件管理域：GUI 的「Hook」设置 tab 要列出**所有标准事件**供勾选，
    # 并显示当前生效的「要写入的事件」列表。两者此前都不在快照里 ——
    # 标准清单在 config.yaml 的 hooks.events，生效清单在 settings.hook_events。
    _hooks_cfg = config.get("hooks") or {}
    _hook_events_catalog = [
        {
            "name": e.get("name", ""),
            "description": e.get("description", ""),
            # group：规范词表的分类（会话生命周期 / 工具调用 / …）。词表已扩到
            # 47 项，GUI 需要靠它分组渲染，否则是一张难读的长表。
            "group": e.get("group", ""),
        }
        for e in (_hooks_cfg.get("events") or [])
        if e.get("name")
    ]
    _hook_events_selected = list((config.get("settings") or {}).get("hook_events") or [])
    _hook_clients_summary = [
        {
            "name": cl.get("name", ""),
            "config_path": cl.get("config_path", ""),
            "event_format": cl.get("event_format"),
            "entry_style": cl.get("entry_style", "nested"),
            "fix_supported": bool(cl.get("fix_supported", False)),
            # declared_events 自 2026-10-12 起是该客户端的**能力全集**，GUI 用它算
            # 某个规范事件会写到哪些客户端（先按 event_format 转成该客户端的名字，
            # 再看是否落在集合里）—— 不再只看 fix_supported。
            "declared_events": cl.get("events") or [],
            "scopes": cl.get("scopes") or [],
        }
        for cl in (_hooks_cfg.get("clients") or [])
        if cl.get("name")
    ]

    settings_snapshot = {
        "active_profile": config.get("active_profile", ""),
        "unified_skills_dir": config.get("unified_skills_dir", "~/.skills"),
        "hook_events_catalog": _hook_events_catalog,
        "hook_events_selected": _hook_events_selected,
        "hook_clients": _hook_clients_summary,
        "auto_discover": {
            "enabled": bool((config.get("auto_discover") or {}).get("enabled", False)),
            "scan_paths": (config.get("auto_discover") or {}).get("scan_paths", []),
            "exclude_paths": (config.get("auto_discover") or {}).get("exclude_paths", []),
        },
        # A-8: 不再透出 legacy ``unified_mcp`` 旧键——现代端点库由 ``endpoints`` +
        # ``active_profile`` 表达（含 legacy 包装后的规范化视图）。
        "endpoints": endpoints,
        "platform": {
            "os": _platform_label,
            "default_scan_paths": _default_scan,
            "default_unified_dir": config.get("unified_skills_dir", "~/.skills-manager/skills"),
        },
    }
    try:
        from app_info import read_app_info

        app_info = read_app_info()
    except Exception:
        app_info = {"version": "", "build": 0, "build_number": 0, "semver_ok": False, "full": ""}

    payload: Dict[str, Any] = {
        # DATA-6: this payload's schema_version (1) is the *management snapshot*
        # envelope version — distinct from config.yaml's schema_version (1 or 2,
        # the config file format). Disambiguated by the ``kind`` field below.
        "schema_version": 1,
        "kind": "management",
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "active_profile": config.get("active_profile", ""),
        "app": {
            "name": "Skill MCP Studio",
            "version": app_info.get("version", ""),
            "build": app_info.get("build", 0),
            "build_number": app_info.get("build_number", 0),
            "semver_ok": app_info.get("semver_ok", False),
            "full": app_info.get("full", ""),
        },
    }
    # 全量：把每一块都放进去。行为与引入 --only 之前**逐字段一致**。
    everything = only_set is None
    if everything or "settings" in only_set:
        payload["settings"] = settings_snapshot
    if everything or "agents" in only_set:
        payload["agents"] = agents
        payload["discovered_candidates"] = discovered_candidates
    if everything or "mainstream" in only_set:
        payload["mainstream_tools"] = mainstream_tools
    if everything or "skills" in only_set:
        payload["skills"] = skills_panel
    # ``endpoints`` 与 ``mcp`` 都写 ``mcp`` 键，但粒度不同：
    #   endpoints → 只给端点库本身（纯配置，免扫描）
    #   mcp       → 端点库 + 每客户端挂载 + 每端点审计结论
    # 只给子键、不给整块，是为了让前端**深合并**时不至于把未请求的兄弟键清掉。
    if everything or "mcp" in only_set:
        payload["mcp"] = {
            "endpoints": endpoints,
            "clients": mcp_clients,
            "endpoint_status": endpoint_status,
        }
    elif "endpoints" in only_set:
        payload["mcp"] = {"endpoints": endpoints}
    return payload
