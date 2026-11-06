"""Combine installation, Skills, MCP, hooks, and live capability results."""

from typing import Any, Dict, List, Optional

from hooks_checker import check_hooks
from mcp_checker import inspect_mcp_configuration, load_mcp_servers, summarize_records
from mcp_fixer import _merged_legacy_names
from mcp_probe import probe_mcp
from skill_state import read_skill_states, skill_link_form
from skill_state_auditor import audit_skill_states
from native_disable import read_native_disabled
from tool_registry import detect_installation, effective_tools, normalized_name
from endpoint_library import clients_attached_to, has_explicit_attach
from profile_loader import load_profile
from dashboard_states import classify_record


def _skills_compliant(name: str, scan_result: Dict[str, Any]) -> bool:
    wanted = normalized_name(name)
    rows = [
        row for row in scan_result.get("results", [])
        if normalized_name(row.get("tool_name", "")) == wanted
    ]
    return bool(rows) and all(row.get("status") == "correct" for row in rows)


def _has_group(tool_names: List[str], required: List[str]) -> bool:
    available = set(tool_names)
    return bool(required) and all(name in available for name in required)


CAPABILITY_DISPLAY_NAMES = {
    "hermes_memory": "Hermes memory",
    "tdai": "TDAI",
    "hermes": "Hermes",
}


def _unmanaged_installed_clients(
    registry: List[Dict[str, Any]],
    scan_result: Dict[str, Any],
    *,
    tools_registry: List[Dict[str, Any]] = (),
    exempt: List[str] = (),
) -> List[Dict[str, Any]]:
    """Installed-but-unmanaged clients, minus managed and exempted names.

    Managed means registered in either registry: ``mcp_tools`` (MCP-capable
    clients) or ``tools`` (skills-only clients such as GitHub Copilot — L2
    manages their links even though there is no MCP surface). ``exempt``
    (config ``unmanaged_exempt``) silences known non-skill consumers whose
    links exist anyway (e.g. cc-switch, a config switcher).
    """
    managed_names = set()
    for tool in list(registry) + list(tools_registry):
        for candidate in [tool.get("name", "")] + list(tool.get("aliases", []) or []):
            managed_names.add(normalized_name(candidate))
    exempt_names = {normalized_name(name) for name in exempt}

    unmanaged = {}
    for row in scan_result.get("results", []):
        name = row.get("tool_name", "")
        normalized = normalized_name(name)
        if not row.get("is_installed", False) or normalized in managed_names:
            continue
        if normalized in exempt_names:
            continue
        record = unmanaged.setdefault(
            normalized,
            {"name": name, "skills_compliant": True, "paths": []},
        )
        record["skills_compliant"] = (
            record["skills_compliant"] and row.get("status") == "correct"
        )
        record["paths"].append(row.get("path", ""))
    return list(unmanaged.values())


def _load_tool_servers(tool: Dict[str, Any]) -> Dict[str, Any]:
    """Load and merge MCP servers from the primary ``config_path`` and any
    declared ``config_candidates``.

    Some clients keep the unified Hermes endpoint in an alternate config file
    (e.g. DSH exposes it via ``~/.dsh/mcp.json`` while the registry's primary
    path is the cordis loader-patch). Merging every candidate lets the checker
    report the client as configured whenever the canonical endpoint is present
    in *any* of the expected locations, without changing which file ``--fix-mcp``
    writes to.
    """
    servers: Dict[str, Any] = {}
    primary = load_mcp_servers(
        tool.get("config_path", ""),
        tool.get("format", "json"),
        tool.get("mcp_key_path", ["mcpServers"]),
    )
    servers.update(primary)
    for candidate in tool.get("config_candidates", []) or []:
        if not isinstance(candidate, dict):
            continue
        candidate_servers = load_mcp_servers(
            candidate.get("path", ""),
            candidate.get("format", "json"),
            candidate.get("key_path", tool.get("mcp_key_path", ["mcpServers"])),
        )
        for name, entry in candidate_servers.items():
            servers[name] = _prefer_url_entry(servers.get(name), entry)
    return servers


def _prefer_url_entry(existing: Any, incoming: Any) -> Any:
    """合并候选配置的同名条目时，别让「另一种方式」抹掉真实接入。

    候选文件与主配置可能**同名但不同方式**。本机实测（DeepSeek Harness）：主配置
    ``cordis.patch.yml`` 的 ``hermes`` 是 ``transport: streamable-http`` + 正确 url
    （真实接入统一端点），而候选 ``~/.dsh/mcp.json`` 的 ``hermes`` 是本地 **stdio 桥**
    （``command`` + ``args``，**没有 url**）。旧写法一律 ``servers.update(...)``，于是
    候选的无 url 条目把主配置的 url 覆盖成空，``hermes-home`` 被判
    ``configured=False`` —— 与本函数上方注释声明的「任一位置命中即算」**自相矛盾**，
    把已正确接入的端点报成未接入（假阴性）。

    判据：**有 url 的条目胜出**。两者都有 url 时仍以候选（后合并）为准，保持「候选
    是更权威覆盖层」的既有意图；两者都无 url 时同样以候选为准。
    """
    if isinstance(existing, dict) and existing.get("url"):
        if not (isinstance(incoming, dict) and incoming.get("url")):
            return existing
    return incoming


def _skill_state_fields(name: str, scan_result: Dict[str, Any], tool: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    """Stage-4 L5 fields for one record, derived from the skills scan rows.

    Clients without a registered skills dir (no matching scan row) get empty
    ``skill_states`` with ``skill_link_form="mixed"``: L5 is not applicable and
    the drift audit excludes them. ``records`` fields only grow (design §1.2).

    ``native_disable`` markers (read-only, client-owned; item 7) are applied as
    an overlay on link truth and surfaced via ``native_disabled_skills`` so the
    audit channels can exempt them from the symlink-residue check.
    """
    wanted = normalized_name(name)
    unified = scan_result.get("unified_dir", "")
    native = read_native_disabled(tool or {})
    paths = [
        row.get("expanded_path")
        for row in scan_result.get("results", [])
        if normalized_name(row.get("tool_name", "")) == wanted and row.get("expanded_path")
    ]
    if not unified or not paths:
        return {
            "skill_states": {},
            "skills_enabled_count": 0,
            "skills_total": 0,
            "skill_link_form": "mixed",
            "native_disabled_skills": [],
        }
    states: Dict[str, str] = {}
    forms = set()
    for path in paths:
        forms.add(skill_link_form(path, unified))
        for skill, state in read_skill_states(path, unified, native_disabled=frozenset(native)).items():
            if state == "enabled" or skill not in states:
                states[skill] = state
    return {
        "skill_states": states,
        "skills_enabled_count": sum(1 for value in states.values() if value == "enabled"),
        "skills_total": len(states),
        "skill_link_form": "mixed" if len(forms) > 1 else next(iter(forms)),
        "native_disabled_skills": sorted(native & set(states)),
    }


def check_agents(
    config: Dict[str, Any],
    scan_result: Dict[str, Any],
    *,
    live_probe: bool = False,
    profile: Optional[Dict[str, Any]] = None,
    endpoint_key: Optional[str] = None,
) -> Dict[str, Any]:
    if profile is not None:
        expected = profile
    else:
        # A-8: 通过 profile_loader 规范化解析（含 legacy unified_mcp 包装 + 默认值），
        # 而非直接读 raw ``config["unified_mcp"]``——后者缺默认值，形成静默 no-op
        # 分支（expected_url="" → 所有客户端恒判 not-configured）。无 profile 时
        # 明确抛 ProfileError，而不是把所有客户端静默判为未接入。
        expected = load_profile(config, endpoint_key)["profile"]
    expected_name = expected.get("name", "hermes")
    expected_url = expected.get("url", "")
    # None 安全化：`dict.get(key, default)` 只在**键不存在**时才用 default；
    # 键存在但值为 null（YAML 里写 `probe_timeout:` / `probe_retries:` 留空）会得到
    # None 并被原样传下去，后果比报错更糟：
    #   - timeout=None → urllib 视为「无超时」，探活会**永久挂死**；
    #   - retries=None → mcp_probe 内 `int(None)` 抛 TypeError，被快照的 except
    #     吞成一个误导性错误，真实探活结论丢失。
    # 因此把「显式为 null」与「未设置」一律当作未设置，用文档化默认值。
    _raw_timeout = expected.get("probe_timeout")
    _raw_retries = expected.get("probe_retries")
    probe = probe_mcp(
        expected_url,
        transport=expected.get("transport", "streamable-http"),
        command=expected.get("command"),
        args=expected.get("args"),
        env=expected.get("env"),
        timeout=8.0 if _raw_timeout is None else _raw_timeout,
        token=expected.get("auth_token"),
        token_env=expected.get("auth_token_env"),
        # auth_mode=keychain/file 时按引用取真值（见 auth_secret）；
        # 端点未声明这两个字段时按 None 传入，保持历史行为。
        auth_keychain=expected.get("auth_keychain") or None,
        auth_file=expected.get("auth_file") or None,
        url_policy=expected.get("url_policy", "strict"),
        # 默认重试 1 次：远程网关偶发单次超时（如 k8s.example.com 正常约 0.4s 但会抖动）
        # 不应被当成端点故障，否则总览会把「实际正常的 MCP」显示成「探活不正常」。
        # profile 可用 probe_retries 覆盖（0 = 关闭重试）。
        retries=1 if _raw_retries is None else _raw_retries,
    ) if live_probe else {
        "initialize_ok": False, "tools_list_ok": False, "tool_names": [], "error": "not probed"
    }
    required = expected.get("required_capabilities", {}) or {}
    capability_groups = list(required.keys())
    # hooks 只在端点显式声明 hooks_required 时才适用（v0.29.0 解耦：不再寄生
    # 在能力组键名上）。纯工具端点（如 K8s/Kuboard，无 hooks_required）没有
    # hooks 概念，不应被「客户端未配 hook」拖累其合规判定。
    # 注：读 expected（profile 顶层）而非 required（required_capabilities 字典）——
    # hooks_required 是 profile 级布尔字段，不在 required_capabilities 内；设计
    # 原文写 required.get(...) 会恒为 False，此处修正为 expected.get(...)。
    hooks_required = bool(expected.get("hooks_required", False))
    registry = effective_tools(config)
    # Stage-5 P2: per-client attachment narrows which clients are expected to
    # mount THIS endpoint.  Only when at least one client declares ``mcp_attach``
    # do we filter; otherwise the library keeps the full-matrix behaviour and the
    # result is byte-for-byte identical to stage-2.
    attach_filter_applied = False
    if endpoint_key and has_explicit_attach(config):
        attach_filter_applied = True
        attached = clients_attached_to(config, endpoint_key)
        registry = [
            tool for tool in registry
            if normalized_name(tool.get("name", "")) in attached
        ]
    records = []
    for tool in registry:
        install = detect_installation(tool)
        servers = _load_tool_servers(tool)
        # ``unified_name`` 是**统一 Hermes 端点**在该客户端配置里的条目别名（config.yaml：
        # 「统一端点用独立 key 写入，避免覆盖本地桥」），**只对统一端点成立**。
        # 它由客户端级字段声明，但端点库里不止一个端点，因此绝不能无条件套用：
        # 早先的 ``tool.get("unified_name") or expected_name`` 会让审计 K8s 这类工具端点
        # 时也去查 ``hermes-unified``，读到的是 hermes 的 URL → URL 校验必然失败，把已
        # 正确接入的端点判成「未配置」（实测 Codex/OpenCode 因此长期停在 1/2）。
        #
        # 判据：该端点是否为**统一端点**。统一端点就是 ``active_profile`` 指向的那个
        # （本机即 hermes-home）。``endpoint_key`` 为 None 时检查的是默认端点，即
        # active_profile 本身，同样应使用别名。注意不能写成
        # ``active_key = endpoint_key or config[...]`` —— endpoint_key 非空时该表达式
        # 恒等于 endpoint_key，比较永远相等，别名会被误用到所有端点上（实测该写法
        # 就是本次事故的成因）。
        unified_alias = tool.get("unified_name")
        if unified_alias:
            active_key = config.get("active_profile")
            if endpoint_key is not None and endpoint_key != active_key:
                unified_alias = None
        if (normalized_name(tool.get('name', '')) in ('workbuddy', 'codebuddy')
                and servers.get('WorkBuddy', {}).get('url') == expected_url):
            unified_alias = 'WorkBuddy'
        mcp = inspect_mcp_configuration(
            servers,
            expected_name=unified_alias or expected_name,
            expected_url=expected_url,
            legacy_names=_merged_legacy_names(expected, tool),
        )
        hooks = check_hooks(tool.get("hooks_config_path", "")) if tool.get("hooks_config_path") else {
            "hooks_configured": False, "events": []
        }
        configured_and_probed = mcp["mcp_configured"] and live_probe
        tool_names = probe["tool_names"] if configured_and_probed else []
        capabilities = {
            group: _has_group(tool_names, names)
            for group, names in required.items()
        }
        record = {
            "name": tool.get("name", "Unknown"),
            "installed": install["installed"],
            "install_state": install["install_state"],
            "install_evidence": install["evidence"],
            "app_paths": install["app_paths"],
            "cli_paths": install["cli_paths"],
            "config_paths": install["config_paths"],
            "skills_compliant": _skills_compliant(tool.get("name", ""), scan_result),
            "mcp_configured": mcp["mcp_configured"],
            "configured_url": mcp["configured_url"],
            "mcp_initialize_ok": configured_and_probed and probe["initialize_ok"],
            "mcp_tools_list_ok": configured_and_probed and probe["tools_list_ok"],
            "capabilities": capabilities,
            # 平铺三组能力布尔字段（规格 Status Model）。缺组的 profile 落 False。
            # v0.29.0：移除原第四组平铺字段（剥离该工具后 combined_checker 不再单独上报）。
            "hermes_memory_available": capabilities.get("hermes_memory", False),
            "tdai_available": capabilities.get("tdai", False),
            "hermes_available": capabilities.get("hermes", False),
            "hooks_configured": hooks["hooks_configured"],
            "hooks_required": hooks_required,
            "hook_events": hooks["events"],
            "legacy_channels": mcp["legacy_channels"],
            **_skill_state_fields(tool.get("name", ""), scan_result, tool),
        }
        # U-2: 把单一 rule set（dashboard_states.classify_record）的合规总态
        # green/yellow/red/gray 直接落到每条 record，GUI 与 CLI 消费同一 state。
        # 只传 record：该判定**只看配置**，探活派生字段不参与（见模块文档）。
        record["state"] = classify_record(record)
        records.append(record)
    unmanaged = _unmanaged_installed_clients(
        registry,
        scan_result,
        tools_registry=config.get("tools", []) or [],
        exempt=config.get("unmanaged_exempt", []) or [],
    )
    summary = summarize_records(records)
    summary["unmanaged_mcp"] = len(unmanaged)
    # ARCH-6: make the filtering semantics visible so consumers can tell whether
    # this per-endpoint result was narrowed by explicit client attach (vs the
    # default full-matrix).  False = full matrix / endpoint_key None / no
    # explicit attach declared anywhere.
    summary["attach_filter_applied"] = attach_filter_applied
    result = {
        "endpoint": expected_url,
        "probe": probe,
        "records": records,
        "unmanaged": unmanaged,
        "summary": summary,
        "capability_groups": capability_groups,
    }
    # Stage-4 L5: cross-client skill-state drift is computed once per result and
    # surfaced at the result level (design §4.3); records only grow fields.
    audit = audit_skill_states(result)
    result["skill_state_drift"] = audit["skill_state_drift"]
    summary["skill_state_consistent"] = audit["skill_state_consistent"]
    return result


def result_ok(result: Dict[str, Any], *, strict_skill_state: bool = False) -> bool:
    """退出码判定：**只看配置**，不看探活（连通性）。

    v0.24.0 复审后修正（用户明确要求）：审计的职责是「配置是否正确」，
    端点可达性属于**运行时状态**，不该影响审计退出码。因此这里不再看
    ``probe`` / ``mcp_initialize_ok`` / ``mcp_tools_list_ok`` / ``capabilities``。

    下列情形判为非合规（``False``）：

    - 任一已安装客户端缺必需配置项（skills / MCP 配置 / hooks）；
    - 任一已安装客户端仍留有遗留通道；
    - 存在 unmanaged（未纳管却已安装）客户端。

    端点连通性由**独立的连通性检查入口**手动触发，其结果不参与本判定。

    Stage-4 (design §4.4): by default the L5 skill state is NOT part of this
    judgment. ``strict_skill_state=True`` (CLI ``--strict-skill-state``)
    additionally requires cross-client skill-state consistency.
    """
    for record in result.get("records", []) or []:
        if not record.get("installed"):
            continue
        if not (
            record.get("skills_compliant")
            and record.get("mcp_configured")
            and (record.get("hooks_configured") or not record.get("hooks_required", True))
        ):
            return False
        if record.get("legacy_channels"):
            return False
    if result.get("unmanaged"):
        return False
    if strict_skill_state:
        summary = result.get("summary") or {}
        if "skill_state_consistent" in summary:
            if not summary["skill_state_consistent"]:
                return False
        elif not audit_skill_states(result)["skill_state_consistent"]:
            return False
    return True


def format_combined_report(result: Dict[str, Any]) -> str:
    summary = result["summary"]
    lines = [
        "",
        "=" * 88,
        "  IDE/Agent Skills + Unified MCP Report",
        "=" * 88,
        "  Endpoint: " + result["endpoint"],
        (
            "  Summary: installed={installed} skills={skills_compliant} configured={mcp_configured} "
            "connected={mcp_connected} full={full_capabilities} hooks={hooks_configured} "
            "legacy={legacy_channels} unmanaged={unmanaged_mcp}"
        ).format(**summary),
        "-" * 88,
    ]
    for record in result["records"]:
        if not record["installed"]:
            continue
        status = "OK" if record["mcp_tools_list_ok"] else ("CONFIG" if record["mcp_configured"] else "MISSING")
        legacy = ",".join(record["legacy_channels"]) or "none"
        lines.append(
            "  {name:<16} skills={skills!s:<5} mcp={status:<7} hooks={hooks!s:<5} legacy={legacy}".format(
                name=record["name"], skills=record["skills_compliant"], status=status,
                hooks=record["hooks_configured"], legacy=legacy,
            )
        )
    for record in result.get("unmanaged", []):
        lines.append(
            "  {name:<16} skills={skills!s:<5} mcp=UNMANAGED (no verified registry format)".format(
                name=record["name"], skills=record["skills_compliant"]
            )
        )
    if result["probe"].get("error") and result["probe"]["error"] != "not probed":
        lines.append("  Probe error: " + result["probe"]["error"])
    return "\n".join(lines)


def format_combined_markdown(result: Dict[str, Any]) -> str:
    """Render the same aggregate state as a durable Markdown report section."""
    summary = result["summary"]
    lines = [
        "## IDE / Agent Unified MCP",
        "",
        f"**Endpoint**: `{result['endpoint']}`",
        "",
        (
            "Installed: **{installed}** · Skills compliant: **{skills_compliant}** · "
            "MCP configured: **{mcp_configured}** · Connected: **{mcp_connected}** · "
            "Full capabilities: **{full_capabilities}** · Hooks: **{hooks_configured}** · "
            "Legacy channels: **{legacy_channels}**"
        ).format(**summary),
        f"Unmanaged installed clients: **{summary.get('unmanaged_mcp', 0)}**",
        "",
    ]

    groups = result.get("capability_groups", [])
    cap_headers = [
        CAPABILITY_DISPLAY_NAMES.get(group, group.replace("_", " ").title())
        for group in groups
    ]
    if groups == list(CAPABILITY_DISPLAY_NAMES):
        header = (
            "| Client | Installed | Skills | MCP configured | Initialize | Tools list | "
            "Hermes memory | TDAI | Hermes | Hooks | Legacy channels |"
        )
        separator = "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|"
    else:
        prefix = "| Client | Installed | Skills | MCP configured | Initialize | Tools list | "
        if cap_headers:
            header = prefix + " | ".join(cap_headers) + " | Hooks | Legacy channels |"
        else:
            header = prefix + "Hooks | Legacy channels |"
        separator = "|" + "---|" * (6 + len(groups) + 2)
    lines.extend([header, separator])

    for record in result["records"]:
        legacy = ", ".join(record["legacy_channels"]) or "none"
        capability_values = [
            record.get("capabilities", {}).get(group, False) for group in groups
        ]
        values = [
            record["name"], record["installed"], record["skills_compliant"],
            record["mcp_configured"], record["mcp_initialize_ok"],
            record["mcp_tools_list_ok"],
        ] + capability_values + [record["hooks_configured"], legacy]
        lines.append("| " + " | ".join(str(value) for value in values) + " |")
    if result.get("unmanaged"):
        lines.extend([
            "",
            "### Installed clients without verified MCP repair support",
            "",
        ])
        for record in result["unmanaged"]:
            lines.append(
                f"- `{record['name']}`: Skills compliant={record['skills_compliant']}; "
                "MCP configuration was not modified."
            )
    probe_error = result.get("probe", {}).get("error")
    if probe_error and probe_error != "not probed":
        lines.extend(["", f"Probe error: `{probe_error}`"])
    return "\n".join(lines)
