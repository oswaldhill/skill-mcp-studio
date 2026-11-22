"""MCP 配置修复与去重（写安全链 + 编排）。

纯渲染已拆到 mcp_fixer_render.py（评审清单 P2-16）；本模块保留 validate/写安全链/编排，
并逐名再导出渲染函数，使 `mcp_fixer.<name>` 与拆分前一致。
"""
import json
import os
import re
import shutil
import stat
from typing import Any, Dict, List, Optional, Tuple
from file_atomic import atomic_write as _atomic_write, backup_path as _backup_path
from jsonc_text import mask_jsonc_comments
from mcp_checker import inspect_mcp_configuration, load_mcp_servers
from ops_log import ops_log
from profile_loader import list_profiles, load_profile
from tool_registry import detect_installation, effective_tools, normalized_name
try:
    import tomllib as _toml
except ImportError:  # Python < 3.11
    import tomli as _toml
import yaml


# 再导出：外部多处经 `mcp_fixer` 访问这些名字，路径必须不变。
# `as` 同名字写法同时避免被 ruff F401 当未使用导入删除（见清单 P1-11）。
from mcp_fixer_render import _load_cordis_yaml as _load_cordis_yaml
from mcp_fixer_render import _result as _result
from mcp_fixer_render import _nested_container as _nested_container
from mcp_fixer_render import _bearer_headers as _bearer_headers
from mcp_fixer_render import _toml_string as _toml_string
from mcp_fixer_render import _render_json as _render_json
from mcp_fixer_render import _render_yaml as _render_yaml
from mcp_fixer_render import _render_reasonix as _render_reasonix
from mcp_fixer_render import _toml_section_ranges as _toml_section_ranges
from mcp_fixer_render import _toml_section_tree_ranges as _toml_section_tree_ranges
from mcp_fixer_render import _render_toml as _render_toml
from mcp_fixer_render import _toml_header_end as _toml_header_end
from mcp_fixer_render import _set_toml_field as _set_toml_field
from mcp_fixer_render import _remove_toml_field as _remove_toml_field
from mcp_fixer_render import _set_toml_http_headers as _set_toml_http_headers
from mcp_fixer_render import _remove_toml_http_headers as _remove_toml_http_headers
from mcp_fixer_render import _reasonix_plugin_ranges as _reasonix_plugin_ranges
from mcp_fixer_render import _toml_string_field as _toml_string_field
from mcp_fixer_render import _replace_or_insert_toml_field as _replace_or_insert_toml_field
from mcp_fixer_render import _render_reasonix_toml as _render_reasonix_toml
from mcp_fixer_render import _set_reasonix_headers as _set_reasonix_headers
from mcp_fixer_render import _remove_reasonix_headers as _remove_reasonix_headers
from mcp_fixer_render import _cordis_entry_block as _cordis_entry_block
from mcp_fixer_render import _render_cordis_yaml as _render_cordis_yaml
from mcp_fixer_render import _render as _render
from mcp_fixer_render import resolve_auth_fields as resolve_auth_fields
from mcp_fixer_render import reference_is_evaluated as reference_is_evaluated
from auth_secret import resolve_auth as resolve_auth
from mcp_fixer_render import _render_without_entries as _render_without_entries
from mcp_fixer_render import _render_without_legacy as _render_without_legacy
from mcp_fixer_render import _render_cordis_without_entries as _render_cordis_without_entries
from mcp_fixer_render import _reasonix_servers as _reasonix_servers
from mcp_fixer_render import _toml_target_is_stdio as _toml_target_is_stdio
from mcp_fixer_render import McpEntryConflict as McpEntryConflict


_GENERIC_REMOVAL_MESSAGES = {
    "unchanged": "没有匹配到要移除的条目",
    "dry-run": "将移除匹配到的条目",
    "updated": "条目已移除并校验通过",
}


_LEGACY_REMOVAL_MESSAGES = {
    "unchanged": "没有残留的旧通道条目",
    "dry-run": "将移除旧通道条目",
    "updated": "旧通道条目已移除并校验通过",
}


def _derived_env_name(expected: Dict[str, Any]) -> str:
    """由端点名派生一个合法且稳定的环境变量名（``hermes-home`` → ``HERMES_HOME_MCP_TOKEN``）。

    为什么派生而不是复用服务名/路径：钥匙串服务名可能含连字符
    （``hermes-unified-mcp``）、文件路径必然含斜杠，二者都不是合法变量名。
    派生名只依赖端点名，所以同一端点在所有客户端里同名、跨机器一致。
    """
    from mcp_fixer_render import _ENV_NAME_RE  # 复用同一套合法性判据

    raw = str(expected.get("name") or expected.get("key") or "mcp")
    slug = re.sub(r"[^A-Za-z0-9]+", "_", raw).strip("_").upper()
    if not slug or not slug[0].isalpha():
        slug = "MCP_" + slug
    name = slug + "_MCP_TOKEN"
    return name if _ENV_NAME_RE.match(name) else ""


def _env_name_of(auth: Dict[str, Any]) -> str:
    """引用型凭据在本轮渲染里实际使用的变量名（供消息展示）。"""
    from mcp_fixer_render import env_var_for

    return env_var_for(auth)


def _effective_tools(config: Dict[str, Any]) -> List[Dict[str, Any]]:
    """合并 mcp_tools + tools + discovered，供修复/清理遍历（见 tool_registry.effective_tools）。

    让 discovered_tools.yaml 里持久化的客户端（如 VS Code）也能被 MCP 修复/清理，
    而不是只处理 config.yaml 内置的 ``mcp_tools`` 注册表。
    """
    return effective_tools(config)


def _merged_legacy_names(expected: Dict[str, Any], tool: Dict[str, Any]) -> List[str]:
    """Profile-level legacy names plus per-tool additions (order preserved).

    A client can carry legacy entries whose names collide with other clients'
    canonical names (OpenCode's stdio bridge is named ``hermes`` while its
    canonical entry is ``hermes-unified``); those can only be declared on the
    tool entry, never profile-wide.
    """
    merged = list(expected.get("legacy_names", []) or [])
    for name in tool.get("legacy_names", []) or []:
        if name not in merged:
            merged.append(name)
    return merged


def validate_config_text(tool: Dict[str, Any], text: str) -> None:
    """按客户端声明的格式做解析校验；非法时抛异常。

    与 ``_render_without_entries`` 使用完全相同的解析器，供「还原备份」等
    不经过渲染的路径复用，避免出现第二套格式判定。
    """
    config_format = tool.get("format", "json")
    if config_format == "cordis_yaml":
        _load_cordis_yaml(text)
    elif config_format == "yaml":
        yaml.safe_load(text)
    elif config_format == "json":
        json.loads(text)
    elif config_format == "jsonc":
        # jsonc 允许注释：先按长度一一对应地把注释掩成空格，再按 JSON 解析校验。
        json.loads(mask_jsonc_comments(text))
    elif config_format == "reasonix":
        json.loads(text)
    else:
        _toml.loads(text)


def _validate_written_config(
    tool: Dict[str, Any], name: str, url: str, legacy_names: List[str] = None,
    expect_stdio: bool = False,
) -> None:
    config_format = tool.get("format", "json")
    path = os.path.expanduser(tool.get("config_path", ""))
    key_path = tool.get("mcp_key_path", ["mcpServers"])
    if config_format == "reasonix":
        servers = _reasonix_servers(path, key_path)
    elif config_format in {"toml", "reasonix_toml"}:
        with open(path, "rb") as handle:
            data = _toml.load(handle)
        if config_format == "toml":
            servers = data.get("mcp_servers", {}) if isinstance(data, dict) else {}
        else:
            plugins = data.get("plugins", []) if isinstance(data, dict) else []
            servers = {
                item["name"]: {key: value for key, value in item.items() if key != "name"}
                for item in plugins
                if isinstance(item, dict) and isinstance(item.get("name"), str)
            }
    else:
        servers = load_mcp_servers(path, config_format, key_path)
    if expect_stdio and config_format == "toml":
        # stdio 条目没有 url（端点在 command/args 里），URL 判据永远无法确认它。
        # 这里校验「我们真正写出的那个不变量」：条目仍是 stdio 且没有 url
        # —— 后者正是 Codex 拒绝的混用形态（url is not supported for stdio）。
        entry = servers.get(name, {})
        if not isinstance(entry, dict) or not entry.get("command"):
            raise ValueError("written stdio MCP configuration did not validate")
        if "url" in entry:
            raise ValueError("stdio MCP entry still declares url (rejected by the client)")
        legacy = sorted(item for item in servers if item in set(legacy_names or []))
        if legacy:
            raise ValueError("legacy MCP entries remain after cleanup")
        return
    inspected = inspect_mcp_configuration(
        servers,
        expected_name=name,
        expected_url=url,
        legacy_names=legacy_names or [],
    )
    if not inspected["mcp_configured"]:
        raise ValueError("written MCP configuration did not validate")
    if inspected["legacy_channels"]:
        raise ValueError("legacy MCP entries remain after cleanup")


def _restore_backup(backup_path: str, path: str, mode: int) -> None:
    from file_atomic import restore_backup

    restore_backup(backup_path, path, mode)


def fix_mcp_tool(
    tool: Dict[str, Any],
    expected: Dict[str, Any],
    *,
    dry_run: bool = False,
    use_unified_name: bool = True,
) -> Dict[str, str]:
    """Add or update one canonical MCP entry without removing legacy entries.

    ``use_unified_name`` 控制是否允许使用客户端的 ``unified_name`` 别名（见下）。
    它由调用方按「该端点是否为统一端点」决定；默认 True 保持既有单测调用面不变。
    """
    path = os.path.expanduser(tool.get("config_path", ""))
    if not path:
        return _result(tool, "missing", "configuration path is not configured; no changes made")
    if not tool.get("fix_supported", True):
        reason = tool.get("fix_unsupported_reason", "repair is not supported for this client")
        return _result(tool, "unsupported", reason)

    if tool.get('native_identity_adapter'):
        return _result(tool, 'unchanged',
            '该宿主由原生身份适配器管理；请使用 --native-plan / --native-apply（尚未进行原生验收）')

    # ``unified_name`` 是客户端可选声明的**统一端点别名**：当该客户端里已有同名
    # 本地桥、需要换一个 key 写入时用（现行 config.yaml 已无客户端声明该字段，
    # 2026-11-05 全平台统一用端点自身的 name）。
    #
    # 它只对统一端点成立（``use_unified_name``）。端点库里通常不止一个端点，若无条件
    # 套用，每个端点都会被写成同一个 key、互相覆盖，最后只剩最后一个端点的 URL ——
    # 而审计阶段又会拿这个 key 去核对所有端点，于是把已正确接入的端点判为未配置。
    # ``_endpoint_profiles`` 的既有约定也是「按各自的 name 写入」。
    name = tool.get("unified_name") if use_unified_name else None
    name = name or expected.get("name", "hermes")
    url = expected.get("url", "")
    # A native identity repair owns its alias/runtime Header. A generic repair
    # must not fetch a secret, add a duplicate hermes key, or flatten Cordis insert.
    from config_codec import native_managed_connection
    if os.path.isfile(path):
        try:
            with open(path, encoding='utf-8') as current:
                if native_managed_connection(tool, current.read(), url):
                    return _result(tool, 'unchanged',
                        '原生身份配置保持不变；名称、凭据与验收请使用 --native-plan / --native-apply')
        except (OSError, UnicodeError):
            pass
    # 鉴权：按端点的 ``auth_mode`` 决定写法（见 auth_secret 模块头）：
    #
    # * ``token``（默认）—— 与历史行为完全一致：``auth_token`` 明文以 Bearer 头
    #   写进客户端配置。本机单用户场景，且 token 本来就在本地 profiles 里。
    # * ``env`` / ``keychain`` / ``file`` —— 配置里只写**引用**（变量名 / 服务名 /
    #   文件路径），明文不落进任何客户端配置文件。这是本轮新增的能力：此前用户
    #   把 token 存进钥匙串后，工具仍然只认 ``auth_token`` 明文，配置里必然会
    #   抄一份，钥匙串等于白存。
    #
    # 引用型不需要读出明文（配置只要知道引用怎么写），所以这里用 resolve_for_fix：
    # 钥匙串尚未授权时 --fix-mcp 也不会失败。
    # 引用型凭据在客户端配置里的变量名：env 模式用端点声明的名字，其余用
    # 「端点 key 派生」的确定性名字（如 HERMES_HOME_MCP_TOKEN）。派生名保证
    # 同一端点在所有客户端里同名 —— 用户注入一次即可，且不会把服务名/路径
    # 这种非法变量名写进配置。
    derived_env = _derived_env_name(expected)
    auth = resolve_auth_fields({**expected, "auth_env_name": derived_env})
    token = auth.get("token") or ""
    # 引用型若客户端支持「根 env 块」，写入时需要真值（客户端启动后据此注入环境）。
    # 这里只在**该客户端确实会用它**时才读取 —— 对不支持 env 块的客户端，读钥匙串
    # 只会白白触发一次系统授权弹窗。读取失败不阻断写盘：配置照常写入引用，只是
    # env 块留空，结果消息如实提示「真值未取到」。
    root_env_style = str(tool.get("mcp_root_env_style") or "")
    auth_unresolved = ""
    if auth.get("mode") != "token" and reference_is_evaluated(
        tool.get("format", "json"), auth.get("mode"), root_env_style, auth
    ) and root_env_style:
        resolved = resolve_auth(expected)
        if resolved["ok"]:
            auth = {**auth, "evaluated_token": resolved["token"]}
        else:
            auth_unresolved = resolved["error"]
    if auth.get("mode") != "token" and not auth.get("env_var") and not auth.get("keychain_service") and not auth.get("file_path"):
        return _result(
            tool,
            "unsupported",
            f"端点的 auth_mode={auth.get('mode')} 但没有声明对应的来源字段"
            f"（auth_token_env / auth_keychain / auth_file），无法写引用；"
            "请先用 --update-endpoint 补齐来源，或改回 auth_mode=token。",
        )
    existed = os.path.isfile(path)
    config_format = tool.get("format", "json")
    initial = "{}\n" if config_format in ("json", "jsonc") else ""
    if config_format == "reasonix":
        key_path = tool.get("mcp_key_path", ["mcpServers"])
        initial = json.dumps({key_path[0]: []}, indent=2) + "\n"
    try:
        if existed:
            with open(path, "r", encoding="utf-8") as handle:
                original = handle.read()
            # 「文件存在」不等于「文件里有配置」：客户端首次启动时往往会先创建
            # 一个 0 字节的 mcp.json（VS Code 实况：~/Library/Application Support/
            # Code/User/mcp.json 一直是 0 字节）。此前把空内容直接交给 JSON
            # 解析器，报 "Expecting value: line 1 column 1"，于是修复永远失败、
            # 而界面上只看到一条 error——用户感知就是「点了修复，一直不生效」。
            # 空文件等价于「没有配置」，按初始骨架处理。
            if not original.strip():
                original = initial
        else:
            original = initial
    except OSError:
        return _result(tool, "error", "configuration could not be read; no changes made")

    # 渲染与「读取用户配置」是两件事，必须分开报错。
    #
    # 2026-10-11 实测的 Codex 修复失败：渲染器把 url 插进了上一个表、产出非法 TOML，
    # 而下面这个 except 把 TOMLDecodeError 一并吞掉、统一报成「你的配置解析不了」。
    # 于是「工具写坏了自己」被误报成「用户配置文件有问题」，排查方向被引向用户的
    # 配置文件（实际那份文件完全合法）。这里改为：渲染异常单独归因，并把根因
    # （异常类型 + 首行信息）留在消息里，便于一眼看出是谁的问题。
    try:
        rendered = _render(tool, original, name, url, token, auth=auth)
    except McpEntryConflict as exc:
        # 「目标 key 被 stdio 条目占用」是**可预期的冲突**，不是内部异常：不写盘、
        # 报 unsupported（scan.py 映射为 ⏭️，不计入 repair_errors），并把处置办法
        # 直接放在消息里。此前这种情况被谎报成 unchanged「already configured」，
        # 于是审计说未配置、修复器说已配置，GUI 会一直显示「修复 MCP」而点了没反应。
        return _result(tool, "unsupported", str(exc))
    except (ValueError, TypeError, json.JSONDecodeError) as exc:
        detail = str(exc).splitlines()[0] if str(exc) else type(exc).__name__
        return _result(
            tool,
            "error",
            f"renderer could not produce a valid configuration ({detail}); "
            "no changes made",
        )
    except OSError:
        return _result(tool, "error", "configuration could not be read; no changes made")

    if rendered == original:
        return _result(tool, "unchanged", f"endpoint {name!r} is already configured")
    if dry_run:
        return _result(tool, "dry-run", f"endpoint {name!r} would be updated")

    mode = stat.S_IMODE(os.stat(path).st_mode) if existed else 0o600
    backup_path = _backup_path(path) if existed else ""
    if existed:
        try:
            shutil.copy2(path, backup_path)
        except OSError:
            return _result(tool, "error", "backup could not be created; no changes made")

    try:
        parent = os.path.dirname(path) or "."
        if os.path.islink(parent) and not os.path.exists(parent):
            raise OSError(
                f"父目录 {parent} 是失效符号链接（目标磁盘可能未挂载），无法写入"
            )
        os.makedirs(parent, exist_ok=True)
        _atomic_write(path, rendered, mode)
    except OSError as exc:
        reason = str(exc) if "失效符号链接" in str(exc) else "atomic write failed; original configuration is unchanged"
        return _result(tool, "error", reason)

    try:
        # stdio 条目的端点在 command/args 里，没有 url 字段 —— URL 判据确认不了它，
        # 必须按类型选择校验口径（否则删掉残留 url 后会被误判失败并回滚）。
        _expect_stdio = (
            config_format == "toml"
            and existed
            and _toml_target_is_stdio(original, f"mcp_servers.{name}")
        )
        _validate_written_config(tool, name, url, expect_stdio=_expect_stdio)
    except (OSError, ValueError, TypeError, json.JSONDecodeError):
        try:
            if existed:
                _restore_backup(backup_path, path, mode)
            elif os.path.exists(path):
                os.unlink(path)
        except OSError:
            return _result(tool, "error", "validation failed and automatic rollback failed")
        return _result(tool, "error", "validation failed; original configuration was rolled back")

    action = "updated" if existed else "created"
    # 引用型凭据：如实区分「客户端会求值」与「写的是占位符」。
    #
    # 前者（Codex 的 bearer_token_env_var）配置写完就能连；后者写进 JSON/YAML/Cordis
    # 的 `${env.X}` 不会被这些客户端解析 —— 若只报「updated and verified」，用户会
    # 以为接入完成，实际连不上。把需要做的下一步直接写进消息里。
    if auth.get("mode") not in (None, "token") and not reference_is_evaluated(
        tool.get("format", "json"), auth.get("mode"), root_env_style, auth
    ):
        var = _env_name_of(auth)
        return _result(
            tool,
            action,
            f"endpoint {name!r} 已写入引用（不落明文）；该客户端不会解析占位符，"
            f"需把真值注入环境变量 {var} 后生效"
            f"（--auth-secret-status {name} 可查看来源与注入命令）",
        )
    if root_env_style and auth.get("mode") not in (None, "token"):
        var = _env_name_of(auth)
        if auth_unresolved:
            return _result(
                tool,
                action,
                f"endpoint {name!r} 已写入引用（不落明文），但真值未取到（{auth_unresolved}），"
                f"客户端 {root_env_style} 块暂为空；修复后重跑即可补齐",
            )
        return _result(
            tool,
            action,
            f"endpoint {name!r} 已写入引用（不落明文），真值已注入客户端 {root_env_style} 块（{var}）",
        )
    return _result(tool, action, f"endpoint {name!r} updated and verified")


def _endpoint_profiles(config: Dict[str, Any]) -> List[Tuple[str, Dict[str, Any]]]:
    """Resolve the endpoint library to ``[(key, profile_dict), ...]``.

    Returns every managed endpoint in display order (stage-5 P2: a client with
    no explicit ``mcp_attach`` mounts every endpoint, so ``--fix-mcp`` must write
    each one by its own ``name``).
    """
    out: List[Tuple[str, Dict[str, Any]]] = []
    for key in list_profiles(config):
        out.append((key, load_profile(config, key, config_path=None)["profile"]))
    return out


def fix_mcp_clients(
    config: Dict[str, Any],
    *,
    dry_run: bool = False,
    profile: Optional[Dict[str, Any]] = None,
    client: Optional[str] = None,
    profile_key: Optional[str] = None,
) -> List[Dict[str, str]]:
    """Repair installed registry clients against every managed MCP endpoint.

    When ``profile`` is given, only that single endpoint is written (the
    ``--profile`` path); otherwise every endpoint in the library is written so
    each MCP-capable client ends up configured for all managed endpoints.
    ``profile_key`` 是该端点在端点库里的 key（``load_profile(...)["name"]``），
    用于判定它是否为统一端点；缺省时退回 ``active_profile``。

    ``client`` narrows the repair to a single registry entry by name
    (normalized comparison); when omitted every installed client is repaired.
    """
    active_key = config.get("active_profile")
    if profile is not None:
        endpoint_pairs = [(profile_key or active_key, profile)]
    else:
        endpoint_pairs = _endpoint_profiles(config)
    wanted = normalized_name(client) if client else None
    results = []
    for tool in _effective_tools(config):
        tool_key = normalized_name(tool.get("name", ""))
        if wanted is not None and tool_key != wanted:
            ops_log("fix_mcp_skip", wanted=wanted, name=tool.get("name"), normalized=tool_key)
            continue
        # 无 MCP 配置路径的客户端（纯 skills / unmanaged）不参与 MCP 修复，
        # 而不是每个端点都报一条「missing」噪音。
        if not tool.get("config_path"):
            continue
        if not detect_installation(tool)["installed"]:
            results.append(_result(tool, "not-installed", "客户端未安装，跳过"))
            continue
        # 记录「哪些端点本次确实落地」，供随后的申报同步使用。
        # fix_mcp_tool 的返回体不含端点标识（只有 name/path/status/message），
        # 因此必须在这里按端点逐个记录，不能事后从 results 反推——
        # 事后反推会把「某个端点失败」误判成「全部端点都成功」。
        ready_keys: List[str] = []
        for _ep_key, expected in endpoint_pairs:
            # 只有统一端点（端点库 key == active_profile）才用 unified_name 别名；
            # 其余端点按各自的正典名写入，避免所有端点挤进同一个 key 互相覆盖。
            result = fix_mcp_tool(
                tool,
                expected,
                dry_run=dry_run,
                use_unified_name=(_ep_key == active_key),
            )
            results.append(result)
            if result.get("status") in ("updated", "unchanged"):
                ready_keys.append(_ep_key)
            ops_log(
                "fix_mcp_result",
                name=tool.get("name"),
                normalized=tool_key,
                endpoint=expected.get("name", _ep_key),
                status=result.get("status"),
                path=result.get("path"),
                message=result.get("message"),
            )
        # ---- 申报同步（纳管）----
        #
        # 背景（2026-11-22 用户实测）：Codex 申报 mcp_attach=['K8s']，但配置里
        # 实际还挂着 hermes-home。修复逻辑只看「客户端配置文件里有没有这个端点」，
        # 看到已有便报 unchanged，**从不回写申报**。于是修复后：
        #   配置文件 hermes 在 ✓ / 申报仍只有 K8s ✗ / 面板显示 1/1 ✗
        # 三者长期脱节，用户点多少次「修复 MCP」都不会把漏申报的端点纳管进来。
        #
        # 这里在修复完成后，把「本次确实落地的端点」写回 client_mcp_attach，
        # 使申报、配置与面板三处收敛到同一事实。
        synced = _sync_client_attach(
            config, tool, ready_keys, dry_run=dry_run,
        )
        if synced:
            ops_log(
                "fix_mcp_attach_sync",
                name=tool.get("name"),
                normalized=tool_key,
                added=synced.get("added"),
                attach=synced.get("attach"),
                status=synced.get("status"),
            )
    ops_log("fix_mcp_end", wanted=wanted, total=len(results))
    return results


def _sync_client_attach(
    config: Dict[str, Any],
    tool: Dict[str, Any],
    ready_keys: List[str],
    *,
    dry_run: bool,
) -> Optional[Dict[str, Any]]:
    """把已就绪的端点补进该客户端的 ``mcp_attach`` 申报。

    ``ready_keys`` 由调用方按端点逐个记录（status=updated/unchanged），
    不从事后结果反推。返回 ``{"added", "attach", "status"}``，无变化返回 ``None``。

    设计约束：

    * **只增不减**：只把缺的端点补进去，绝不因为某端点没挂上就把它从申报里删除。
      申报表达「期望挂哪些」，删除会让用户明确要求的端点静默消失。
    * **未申报者不凭空改为显式列表**：端点库语义是「未声明 mcp_attach = 挂全部
      端点」。若客户端原本没有 mcp_attach，就不补一份与全集等价的显式列表 ——
      那会把它从「自动」变成「手动」，收窄了未来新增端点的自动挂载。
    * **dry_run 不写盘**：只回报打算纳管什么，供用户预览。
    * 写盘复用 ``endpoint_store.set_client_attach``，不新增写路径。
    """
    if not ready_keys:
        return None

    declared = tool.get("mcp_attach")
    if not declared:
        # 未显式声明 = 默认挂全部；不改写成显式列表（见函数头约束）。
        return None

    current = [k for k in (declared or []) if isinstance(k, str) and k]
    # 按端点库顺序排，避免申报列表因修复顺序不同而抖动。
    # 端点库读取失败时退回 ready_keys 的原始顺序：申报同步是「锦上添花」，
    # 不能因为读不到端点库就把用户已请求的端点漏掉。
    try:
        from endpoint_library import list_endpoints

        library_order = [k for k in list_endpoints(config) if k in ready_keys]
    except Exception:  # noqa: BLE001 - 端点库不可读时不让纳管整个失效
        library_order = list(ready_keys)
    if not library_order:
        library_order = list(ready_keys)
    added = [k for k in library_order if k not in current]
    if not added:
        return None
    new_attach = current + added
    if dry_run:
        return {"added": added, "attach": new_attach, "status": "dry-run"}

    from endpoint_store import set_client_attach

    outcome = set_client_attach(config, tool.get("name", ""), new_attach, dry_run=False)
    status = outcome.get("status", "error")
    if status != "error":
        # 就地更新内存中的 tool，避免同一进程内后续读取仍看到旧申报
        tool["mcp_attach"] = new_attach
    return {"added": added, "attach": new_attach, "status": status}


def remove_mcp_entries_tool(
    tool: Dict[str, Any],
    keys: List[str],
    *,
    dry_run: bool = False,
    messages: Optional[Dict[str, str]] = None,
) -> Dict[str, str]:
    """移除指定 key 的 MCP 条目（通用原语）。

    安全链与旧 ``remove_legacy_mcp_tool`` 完全一致：解析 → 备份 → 重新序列化 →
    再次解析校验 → 原子写。``messages`` 允许调用方覆盖 updated/unchanged/dry-run
    三个结果文案（legacy 包装用旧文案保持向后兼容）。
    """
    labels = messages or _GENERIC_REMOVAL_MESSAGES
    path = os.path.expanduser(tool.get("config_path", ""))
    if not path or not os.path.isfile(path):
        return _result(tool, "missing", "配置文件缺失，未做改动")
    if not tool.get("fix_supported", True):
        reason = tool.get("fix_unsupported_reason", "该客户端不支持此项修复")
        return _result(tool, "unsupported", reason)

    targets = [k for k in keys if isinstance(k, str) and k]
    if not targets:
        return _result(tool, "unchanged", labels["unchanged"])

    try:
        with open(path, "r", encoding="utf-8") as handle:
            original = handle.read()
        rendered = _render_without_entries(tool, original, targets)
    except (OSError, ValueError, TypeError, json.JSONDecodeError):
        return _result(tool, "error", "配置读取或解析失败，未做改动")

    if rendered == original:
        return _result(tool, "unchanged", labels["unchanged"])
    if dry_run:
        return _result(tool, "dry-run", labels["dry-run"])

    mode = stat.S_IMODE(os.stat(path).st_mode)
    backup_path = _backup_path(path)
    try:
        shutil.copy2(path, backup_path)
    except OSError:
        return _result(tool, "error", "无法创建备份，未做改动")

    try:
        _atomic_write(path, rendered, mode)
    except OSError:
        return _result(tool, "error", "原子写入失败，原配置未变")

    result = _result(tool, "updated", labels["updated"])
    result["backup"] = backup_path
    return result


def remove_legacy_mcp_tool(
    tool: Dict[str, Any],
    expected: Dict[str, Any],
    *,
    dry_run: bool = False,
) -> Dict[str, str]:
    """纯粹移除旧通道（legacy）条目，不校验正典端点是否已配置。

    删除旧通道不应以「正典端点已接入」为前提——正典端点缺失/待接入时，旧
    通道可能是客户端当前唯一连接，但用户仍有权选择先删旧通道、之后再用
    --fix-mcp 重新接入。实现已泛化为 ``remove_mcp_entries_tool``；此处只负责
    解析出 legacy 名单并沿用旧的输出文案（GUI 依赖字符串匹配）。
    """
    legacy_names = _merged_legacy_names(expected, tool)
    return remove_mcp_entries_tool(
        tool, legacy_names, dry_run=dry_run, messages=_LEGACY_REMOVAL_MESSAGES
    )


def remove_legacy_mcp_clients(
    config: Dict[str, Any],
    *,
    dry_run: bool = False,
    profile: Optional[Dict[str, Any]] = None,
    client: Optional[str] = None,
) -> List[Dict[str, str]]:
    """Remove legacy entries from installed, supported clients.

    ``client`` narrows the removal to a single registry entry by name
    (normalized comparison); when omitted every installed client is processed.
    """
    if profile is not None:
        expected = profile
    else:
        # A-8: 走 profile_loader 规范化解析（含 legacy unified_mcp 包装），避免 raw
        # ``config["unified_mcp"]`` 的静默 no-op 分支。
        expected = load_profile(config)["profile"]
    wanted = normalized_name(client) if client else None
    results = []
    for tool in _effective_tools(config):
        if wanted is not None and normalized_name(tool.get("name", "")) != wanted:
            continue
        if not detect_installation(tool)["installed"]:
            results.append(_result(tool, "not-installed", "客户端未安装，跳过"))
            continue
        results.append(remove_legacy_mcp_tool(tool, expected, dry_run=dry_run))
    return results
