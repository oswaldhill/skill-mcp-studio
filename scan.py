#!/usr/bin/env python3
"""
Skill MCP Studio - 主入口脚本
用法:
  python3 scan.py                        # 扫描 + 控制台报告（含前置检查）
  python3 scan.py --sync                 # 扫描前同步 git 仓库
  python3 scan.py --analyze              # 扫描 + skills 分布分析
  python3 scan.py --clean                # 扫描 + 工作区清理（提交未提交代码 + 清理临时文件）
  python3 scan.py --clean --no-interactive  # 非交互式清理（自动提交，跳过不确定项）
  python3 scan.py --clean --push         # 清理后自动推送
  python3 scan.py --report               # 生成 Markdown 报告文件
  python3 scan.py --fix                  # 自动修复（备份 + 创建 symlink）
  python3 scan.py --fix --dry-run        # 预览模式
  python3 scan.py --full                 # 完整只读检查 + MCP 探测 + 报告
"""

import sys
import os
import json
import argparse
from typing import Any, Dict, List

_MIN_PYTHON = (3, 11)


def _require_python() -> None:
    """在导入任何 core 模块之前做解释器版本守卫。

    低版本会以「与代码无关」的方式失败（缺语法特性、缺标准库 API），排查成本很高。
    这里提前退出，并给出可直接照做的提示。
    """
    if sys.version_info >= _MIN_PYTHON:
        return
    want = ".".join(str(n) for n in _MIN_PYTHON)
    have = ".".join(str(n) for n in sys.version_info[:3])
    print(f"✗ 需要 Python >= {want}，当前是 {have}（{sys.executable}）", file=sys.stderr)
    print('  本项目声明 requires-python = ">=3.11"（见 pyproject.toml）。', file=sys.stderr)
    print("  若已用 Homebrew 安装 3.11，可显式指定解释器：", file=sys.stderr)
    print("    /opt/homebrew/opt/python@3.11/bin/python3.11 scan.py ...", file=sys.stderr)
    print("  或直接运行一键脚本（会自动挑选解释器）：scripts/ci_parity.sh", file=sys.stderr)
    raise SystemExit(2)


_require_python()

# 添加 core/ 到 sys.path
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "core"))

from config_text import (  # v0.30.0 抽取到 core（保注释 text-rewrite 通道）
    _set_setting_in_text,
)
from scanner import run_scan, load_config
from reporter import print_console_report, write_markdown_report
from fixer import fix_all, print_fix_report
from ops_log import ops_log
from git_sync import (
    validate_unified_dir,
    fix_unified_dir,
    git_pull_if_needed,
    is_git_repo,
)
from change_tracker import (
    compute_changes,
    save_current_state,
    format_change_report,
)
from skills_analyser import (
    get_skills_summary,
    format_analysis_report,
)
from workspace_cleaner import (
    ensure_workspace_clean,
    format_clean_result,
)
from version_checker import (
    check_all_versions,
    format_version_report,
)
from cli_modes import resolve_modes
from combined_checker import check_agents, format_combined_report, result_ok
from frontmatter_audit import (
    audit_skill_frontmatter,
    format_frontmatter_report,
)
from mcp_fixer import fix_mcp_clients, remove_legacy_mcp_clients
from profile_loader import list_profiles, load_profile
from multi_profile_reporter import report_all_profiles
# 阶段四：按需加载与启停（L5）
from skill_state import repo_skill_names, skill_link_form
from skill_toggle import disable_skill, enable_skill
from skill_link_migrator import migrate_client_links
from skill_state_auditor import (
    verify_disable_effective,
    verify_rollback_idempotent,
)
from tool_registry import find_tool, normalized_name, detect_installation, effective_tools
from management_snapshot import build_management_snapshot
from config_store import add_discovered_client, set_unified_dir as store_set_unified_dir
# 阶段五（通用管理台）：端点库 CRUD / 挂载 / MCP 清单
from endpoint_library import endpoint_entries, validate_attachment
from endpoint_store import (
    add_endpoint as store_add_endpoint,
    remove_endpoint as store_remove_endpoint,
    update_endpoint as store_update_endpoint,
    set_client_attach as store_set_client_attach,
)
from mcp_inventory import inventory_client
# 阶段五增量：MCP 条目删除 / 清理与配置备份还原
from config_backups import list_config_backups, restore_config_backup
from mcp_entry_removal import remove_class, remove_entries


def _run_native_identity(args, config, config_path):
    """Native control plane: no endpoint probe, transport fallback or outbox."""
    from native_identity import NativeIdentityService, NativeIdentityError, HOSTS
    from native_evidence import EvidenceError
    service = NativeIdentityService()
    try:
        if args.native_rollback:
            result = service.rollback(args.native_rollback)
        elif args.native_capture:
            result = service.capture(args.native_capture, args.native_slot, args.native_session or '')
        elif args.native_verify:
            result = service.verify(args.native_verify)
        elif args.native_show:
            result = service.show_run(args.native_show)
        elif args.native_runs:
            result = {'runs': service.runs()}
        else:
            endpoint = load_profile(config, args.native_endpoint, config_path)['profile']
            if args.native_identity:
                result = {'hosts': [service.inspect(host, endpoint) for host in HOSTS],
                          'runs': service.runs(), 'queue_action': 'none'}
            elif args.native_start:
                result = service.start_verification(args.native_start, endpoint,
                                                    args.native_repository_key or '')
            else:
                host = args.native_plan or args.native_apply
                if args.native_plan or args.dry_run:
                    result = service.plan(host, endpoint)
                else:
                    result = service.apply(host, endpoint, args.native_if_match or '')
        print(json.dumps({'kind': 'native-identity', **result}, ensure_ascii=False, indent=2))
        return 1 if result.get('ok') is False or result.get('status') in ('blocked', 'failed') else 0
    except (NativeIdentityError, EvidenceError) as exc:
        print(json.dumps({'kind': 'native-identity', 'error_code': str(exc),
                          'queue_action': 'none'}, ensure_ascii=False))
        return 2
    except (OSError, ValueError, KeyError):
        # Never include raw YAML/JSON, source output, credentials or file contents.
        print(json.dumps({'kind': 'native-identity', 'error_code': 'native_operation_failed',
                          'queue_action': 'none'}))
        return 2


def _run_all_profiles(args, config, config_path) -> int:
    """Iterate every profile, run check_agents once each, emit a summary matrix."""
    if getattr(args, "profile", None):
        print("  ❌ --all-profiles 与 --profile 互斥")
        return 2
    try:
        scan_result = run_scan(config_path=args.config, auto_discover=args.discover)
    except Exception as e:
        print(f"  ❌ 扫描失败: {e}")
        return 2

    results = []
    all_ok = True
    config_error = False
    for name in list_profiles(config):
        try:
            bundle = load_profile(config, name, config_path=config_path)
        except Exception as e:
            # 阶段二 §7.2：profile/模板加载失败属「配置错误」→ 退出码 2，
            # 与「端点探测失败 → 1」分层；单 profile 失败不阻断其余（§6.3）。
            print(f"  ❌ profile {name!r} 加载失败: {e}")
            results.append({"profile": name, "ok": False, "error": str(e)})
            all_ok = False
            config_error = True
            continue
        try:
            result = check_agents(
                config, scan_result, live_probe=True, profile=bundle["profile"],
                endpoint_key=name,
            )
            ok = result_ok(
                result, strict_skill_state=getattr(args, "strict_skill_state", False)
            )
            all_ok = all_ok and ok
            results.append({"profile": name, "ok": ok, **result})
        except Exception as e:
            # 审计执行期异常 = 工具自身运行错误（阶段二 §7.2「内部异常」→ 2）。
            results.append({"profile": name, "ok": False, "error": str(e)})
            all_ok = False
            config_error = True

    fmt = getattr(args, "format", None) or "table"
    print("")
    print(report_all_profiles(results, fmt=fmt, active_profile=config.get("active_profile", "")))
    if config_error:
        return 2
    return 0 if all_ok else 1


def _auth_summary(entry: dict) -> str:
    """One-line credential summary for ``--list-endpoints``（不含明文）。"""
    from auth_secret import auth_configured, normalize_auth_mode

    mode = normalize_auth_mode(entry)
    if not auth_configured(entry):
        return f"{mode}(未配置)"
    if mode == "env":
        return f"env:{entry.get('auth_token_env')}"
    if mode == "keychain":
        return f"keychain:{entry.get('auth_keychain')}"
    if mode == "file":
        return f"file:{entry.get('auth_file')}"
    return "token(明文)"


#: auth_mode → 声明来源所需的命令行参数（错误提示与校验共用一处定义）。
_AUTH_SOURCE_FLAG = {
    "env": "--endpoint-auth-env <变量名>",
    "keychain": "--endpoint-auth-keychain <钥匙串服务名>",
    "file": "--endpoint-auth-file <凭据文件路径>",
}


def _auth_source_of(auth_fields: dict) -> str:
    """从归一后的 auth 字段里取「用户本次实际声明的来源」值（可能为空串）。"""
    mode = auth_fields.get("auth_mode")
    if mode == "env":
        return auth_fields.get("auth_token_env") or ""
    if mode == "keychain":
        return auth_fields.get("auth_keychain") or ""
    if mode == "file":
        return auth_fields.get("auth_file") or ""
    return ""


def _endpoint_auth_fields_from_args(args) -> dict:
    """把 ``--endpoint-auth-*`` 参数归一成 store 的 ``auth_fields``。

    只有**显式出现在命令行上**的字段才进返回值：``store`` 对 ``None`` 的解释是
    「不改」，而「没写这个参数」与「把这个参数清空」是两件事。因此这里逐项判定
    ``getattr(args, "<dest>") is not None``，而不是用 ``or ""``。
    """
    fields: dict = {}
    mode = getattr(args, "endpoint_auth_mode", None)
    if mode is not None:
        fields["auth_mode"] = str(mode).strip().lower()
    for arg_name, dest in (
        ("endpoint_auth_env", "auth_token_env"),
        ("endpoint_auth_keychain", "auth_keychain"),
        ("endpoint_auth_keychain_account", "auth_keychain_account"),
        ("endpoint_auth_file", "auth_file"),
    ):
        value = getattr(args, arg_name, None)
        if value is not None:
            fields[dest] = str(value).strip()
    return fields


def _git_status_text(info: dict) -> str:
    """把一条源状态压成一行可读摘要（GUI 用结构化字段，这里只给终端）。"""
    if info.get("skipped"):
        return "⏸ 已禁用"
    if info.get("error"):
        return f"✗ {info['error']}"
    bits = [info.get("branch") or "?"]
    if info.get("head"):
        bits.append(info["head"])
    ahead, behind = info.get("ahead") or 0, info.get("behind") or 0
    if ahead and behind:
        bits.append(f"↑{ahead} ↓{behind} 分叉")
    elif ahead:
        bits.append(f"↑{ahead}")
    elif behind:
        bits.append(f"↓{behind}")
    else:
        bits.append("最新")
    if info.get("dirty"):
        bits.append(f"脏({info.get('dirty_files', 0)})")
    bits.append(f"{info.get('skill_count', 0)} 技能")
    if info.get("nested_count"):
        bits.append(f"+{info['nested_count']} 嵌套")
    return " · ".join(bits)


def _run_git_source_commands(args, config=None, config_path=None) -> int:  # noqa: C901 - 早返回分派，保持单点可读
    """Git 技能源的一组早返回出口（登记 / 发现 / 检查 / 拉取 / 推送）。

    写操作全部支持 ``--dry-run``；默认动作是**只读检查**。
    返回退出码：0 全绿；1 有源失败；2 参数或执行错误。
    """
    import git_sources as gs
    import git_sync_ops as ops

    as_json = getattr(args, "format", None) == "json"

    def emit(payload, code=0):
        if as_json:
            print(json.dumps(payload, ensure_ascii=False, indent=2))
        elif payload.get("message"):
            print(f"  {payload['message']}")
        return code

    # ── 自动接管（2026-11-09）：统一目录已是 git 工作区时，无需用户再手输一遍 ──
    if getattr(args, "adopt_git_source", False):
        unified = (config or {}).get("unified_skills_dir") or ""
        res = gs.adopt_unified_dir(
            config_path,
            unified_dir=unified,
            dry_run=bool(getattr(args, "dry_run", False)),
        )
        if as_json:
            print(json.dumps(res, ensure_ascii=False, indent=2))
        else:
            print(f"  {res.get('message', '')}")
        return 0 if res.get("status") in ("adopted", "dry-run", "already-configured") else 2

    # ── 发现（纯只读，不需要登记）────────────────────────────────
    if getattr(args, "git_discover", None):
        found = gs.discover_skills(args.git_discover)
        payload = {
            "kind": "git-discover",
            "path": os.path.abspath(os.path.expanduser(args.git_discover)),
            "skill_count": len(found["top_level"]),
            "skills": found["top_level"],
            "nested": found["nested"],
        }
        if as_json:
            print(json.dumps(payload, ensure_ascii=False, indent=2))
        else:
            print(f"\n  目录：{payload['path']}")
            print(f"  顶层技能 {payload['skill_count']} 个")
            for name in found["top_level"]:
                print(f"    · {name}")
            if found["nested"]:
                print("  嵌套技能（不计入顶层数量）：")
                for top, items in found["nested"].items():
                    print(f"    {top}/ → {len(items)} 个")
        return 0

    # ── 登记 / 移除 ────────────────────────────────────────────
    if getattr(args, "add_git_source", None):
        res = gs.add_source(
            args.add_git_source,
            source_id=getattr(args, "git_source_id", None) or "",
            label=getattr(args, "git_source_label", None) or "",
        )
        return emit(res, 0 if res.get("ok") else 2)

    if getattr(args, "remove_git_source", None):
        res = gs.remove_source(args.remove_git_source)
        return emit(res, 0 if res.get("ok") else 2)

    if getattr(args, "set_primary_git_source", None):
        res = gs.set_primary(args.set_primary_git_source)
        if not as_json and res.get("ok"):
            print(f"  统一技能目录已指向「{res['id']}」：{res['path']}")
        return emit(res, 0 if res.get("ok") else 2)

    # ── clone（从 Git 直接拉取）──────────────────────────────────
    if getattr(args, "clone_git_source", None):
        target = getattr(args, "git_source_target", None)
        if not target:
            return emit({"ok": False, "message": "缺少 --git-source-target"}, 2)
        res = ops.clone_source(
            args.clone_git_source,
            target,
            source_id=getattr(args, "git_source_id", None) or "",
            branch=getattr(args, "git_branch", None) or "",
            dry_run=bool(getattr(args, "dry_run", False)),
        )
        if not as_json and res.get("ok"):
            print(f"  {res['message']}")
            print(f"  可用 --add-git-source {res.get('target','')} 登记为技能源")
        return emit(res, 0 if res.get("ok") else 1)

    # ── 检查 / 拉取 / 推送（批量，走登记表）────────────────────
    dry = bool(getattr(args, "dry_run", False))
    if getattr(args, "check_git_sources", False):
        results = [ops.check_source(e["id"], e["path"]) for e in gs.load_sources()
                   if e.get("enabled", True)]
        summary = {
            "total": len(results),
            "ok": sum(1 for r in results if r.get("ok")),
            "failed": sum(1 for r in results if not r.get("ok")),
        }
        if as_json:
            print(json.dumps({"kind": "git-check", "summary": summary, "results": results},
                             ensure_ascii=False, indent=2))
        else:
            print("\n  Git 技能源检查：")
            for r in results:
                print(f"    [{r['status']}] {r['id']}: {r['message']}")
            print(f"  共 {summary['total']} 个，{summary['ok']} 个正常，{summary['failed']} 个失败\n")
        return 0 if summary["failed"] == 0 else 1

    if getattr(args, "pull_git_sources", False):
        mode = "merge" if getattr(args, "git_merge", False) else "ff-only"
        results, summary = ops.run_on_all("pull", mode=mode, dry_run=dry)
        if as_json:
            print(json.dumps({"kind": "git-pull", "summary": summary, "results": results},
                             ensure_ascii=False, indent=2))
        else:
            print(f"\n  Git 技能源拉取（{'合并' if mode == 'merge' else '仅快进'}"
                  f"{'，预演' if dry else ''}）：")
            for r in results:
                print(f"    [{r['status']}] {r['id']}: {r['message']}")
            print(f"  共 {summary['total']} 个，{summary['ok']} 个成功\n")
        return 0 if summary["failed"] == 0 else 1

    if getattr(args, "commit_git_sources", False):
        message = getattr(args, "git_commit_message", None) or ""
        results, summary = ops.run_on_all("commit", dry_run=dry, message=message)
        # JSON 模式必须输出结构化结果（v0.47.4 修复）。
        # 此前只写了 `if not as_json:` 的文本分支，带 --format json 时 stdout 是空串，
        # GUI 的 JSON.parse 得到 {} → dirty 恒为空 → 明明有 7 个未提交改动却弹
        # 「没有改动可提交」。与 push 分支保持一致的结构。
        if as_json:
            print(json.dumps({
                "kind": "git-commit",
                "dry_run": dry,
                "summary": summary,
                "results": results,
            }, ensure_ascii=False, indent=2))
        else:
            print(f"\n  Git 技能源提交{'（预演）' if dry else ''}：")
            for r in results:
                print(f"    [{r['status']}] {r['id']}: {r['message']}")
                counts = r.get("counts") or {}
                if counts:
                    detail = " · ".join(f"{k} {v}" for k, v in counts.items())
                    print(f"       {detail}")
            print(f"  共 {summary['total']} 个，{summary['ok']} 个成功\n")
        return 0 if summary["failed"] == 0 else 1

    if getattr(args, "push_git_sources", False):
        results, summary = ops.run_on_all("push", dry_run=dry)
        if as_json:
            print(json.dumps({"kind": "git-push", "summary": summary, "results": results},
                             ensure_ascii=False, indent=2))
        else:
            print(f"\n  Git 技能源推送{'（预演）' if dry else ''}：")
            for r in results:
                print(f"    [{r['status']}] {r['id']}: {r['message']}")
            print(f"  共 {summary['total']} 个，{summary['ok']} 个成功\n")
        return 0 if summary["failed"] == 0 else 1

    # ── 默认：列出全部源（只读）────────────────────────────────
    results = gs.check_all(include_disabled=True)
    summary = gs.summarize(results)
    if as_json:
        print(json.dumps({"kind": "git-sources", "summary": summary, "sources": results},
                         ensure_ascii=False, indent=2))
        return 0
    print("\n  Git 技能源：")
    if not results:
        print("    （尚未登记任何 Git 源；用 --add-git-source <path> 添加）")
    for info in results:
        mark = "★ " if info.get("primary") else "  "
        print(f"    {mark}{info.get('id')}: {_git_status_text(info)}")
        print(f"      {info.get('path', '')}")
    if results:
        print(
            f"\n  共 {summary['total']} 个（启用 {summary['enabled']}）"
            f" · 落后 {summary['behind']} · 领先 {summary['ahead']}"
            f" · 脏 {summary['dirty']} · 技能 {summary['skills']}"
        )
        if summary.get("primary_missing"):
            print("  ⚠️ 尚未指定统一技能目录（= 主 Git 源）；用 --set-primary-git-source <id> 指定")
        else:
            print(f"  统一技能目录：{summary['primary_path']}（源 {summary['primary_id']}）")
        print("")
    return 0


def _run_list_endpoints(args, config, config_path) -> int:
    """Read-only: print the endpoint library table."""
    print("\n  端点库（endpoint library）:")
    print("  " + "-" * 62)
    for entry in endpoint_entries(config):
        print(
            f"    - {entry.get('key','?')}: name={entry.get('name','')!r} "
            f"url={entry.get('url','')!r} transport={entry.get('transport','streamable-http')!r} "
            f"auth={_auth_summary(entry)}"
        )
    print("")
    return 0


def _run_add_endpoint(args, config, config_path) -> int:
    key = args.add_endpoint
    url = getattr(args, "endpoint_url", None) or ""
    name = getattr(args, "endpoint_name", None) or ""
    transport = getattr(args, "endpoint_transport", None) or "streamable-http"
    command = getattr(args, "endpoint_command", None)
    required_raw = getattr(args, "endpoint_required_yaml", None)
    required = {}
    if required_raw:
        try:
            required = json.loads(required_raw)
        except (ValueError, TypeError) as exc:
            print(f"  ❌ --endpoint-required-yaml 解析失败（需 JSON 对象）: {exc}")
            return 2
        if not isinstance(required, dict):
            print("  ❌ --endpoint-required-yaml 必须是 {group: [tool...]} JSON 对象")
            return 2
    if not name:
        name = key
    if transport == "stdio":
        if not command:
            print("  ❌ stdio 端点需要 --endpoint-command（本地命令）")
            return 2
        profile = {
            "name": name,
            "transport": "stdio",
            "command": command,
            "url_policy": "strict",
            "required_capabilities": required,
        }
    else:
        if not url:
            print("  ❌ streamable-http 端点需要 --endpoint-url")
            return 2
        profile = {
            "name": name,
            "url": url,
            "transport": "streamable-http",
            "url_policy": "strict",
            "required_capabilities": required,
        }
    auth_fields = _endpoint_auth_fields_from_args(args)
    mode = auth_fields.get("auth_mode")
    if mode and mode != "token":
        # 引用型：``--endpoint-auth-token`` 与 auth_mode 语义冲突（一个要存明文，
        # 一个明确说「不存明文」）。静默忽略 token 会让用户以为它被保存了，
        # 写入后必被动下发；这里直接拒绝。
        if getattr(args, "endpoint_auth_token", None):
            print("  ❌ --endpoint-auth-token 与引用型 --endpoint-auth-mode 互斥"
                  "（引用型不在端点库里存明文）")
            return 2
        declared = _auth_source_of(auth_fields)
        if not declared:
            print(f"  ❌ --endpoint-auth-mode {mode} 需要声明来源："
                  f"{_AUTH_SOURCE_FLAG[mode]}")
            return 2
    else:
        profile["auth_mode"] = "token"
    result = store_add_endpoint(
        config, key, profile, dry_run=args.dry_run,
        auth_token=getattr(args, "endpoint_auth_token", None) if mode in (None, "token") else None,
        auth_fields=auth_fields,
    )
    _print_store_result(result)
    return 0 if result["status"] in ("ok", "dry-run") else 2


def _run_remove_endpoint(args, config, config_path) -> int:
    result = store_remove_endpoint(config, args.remove_endpoint, dry_run=args.dry_run)
    _print_store_result(result)
    return 0 if result["status"] in ("ok", "dry-run", "unchanged") else 2


def _run_update_endpoint(args, config, config_path) -> int:
    auth_fields = _endpoint_auth_fields_from_args(args)
    mode = str(getattr(args, "endpoint_auth_mode") or "").strip().lower()
    if mode and mode != "token" and getattr(args, "endpoint_auth_token", None):
        print("  ❌ --endpoint-auth-token 与引用型 --endpoint-auth-mode 互斥"
              "（引用型不在端点库里存明文）")
        return 2
    if mode and mode != "token" and not _auth_source_of(auth_fields):
        entry = next(
            (e for e in endpoint_entries(config) if e.get("key") == args.update_endpoint), {}
        )
        if not (entry.get("auth_token_env") or entry.get("auth_keychain") or entry.get("auth_file")):
            print(f"  ❌ --endpoint-auth-mode {mode} 需要声明来源：{_AUTH_SOURCE_FLAG[mode]}")
            return 2
    if mode == "token" and not getattr(args, "endpoint_auth_token", None):
        # 切回明文时必须显式提供 token，否则端点会变成「声明明文却无 token」，
        # 客户端配置里既没有 Authorization 也没有引用，连接必然 401。
        print("  ❌ 切回 auth_mode=token 需要同时用 --endpoint-auth-token 提供明文 token")
        return 2
    result = store_update_endpoint(
        config,
        args.update_endpoint,
        url=getattr(args, "set_url", None),
        name=getattr(args, "set_name", None),
        auth_token=getattr(args, "endpoint_auth_token", None),
        command=getattr(args, "set_command", None),
        transport=getattr(args, "endpoint_transport", None),
        dry_run=args.dry_run,
        auth_fields=auth_fields,
    )
    _print_store_result(result)
    return 0 if result["status"] in ("ok", "dry-run") else 2


def _run_test_endpoint(args, config, config_path) -> int:
    """探测指定端点：MCP initialize + tools/list，返回 JSON。

    支持两种 transport：
    - streamable-http：用 endpoint url（可选 auth token）
    - stdio：用 endpoint command（本地进程）
    探测结果统一为 ProbeResult 结构。
    """
    from mcp_probe import probe_mcp

    key = args.test_endpoint
    entries = endpoint_entries(config)
    entry = next((e for e in entries if e.get("key") == key), None)
    # 凭据来源：命令行显式给的 --endpoint-auth-mode 优先（GUI 在弹窗里现选、
    # 尚未保存的场景），其次用端点库里已存的声明。
    from auth_secret import (
        normalize_auth_mode,
        resolve_auth,
        resolve_auth_fields,
    )

    auth_decl = dict(entry or {})
    explicit_mode = getattr(args, "endpoint_auth_mode", None)
    if explicit_mode:
        auth_decl["auth_mode"] = str(explicit_mode).strip().lower()
        for arg_name, field in (
            ("endpoint_auth_env", "auth_token_env"),
            ("endpoint_auth_keychain", "auth_keychain"),
            ("endpoint_auth_file", "auth_file"),
        ):
            if getattr(args, arg_name, None):
                auth_decl[field] = getattr(args, arg_name)
    auth_mode = normalize_auth_mode(auth_decl)
    auth_error = ""
    if auth_mode != "token":
        resolved = resolve_auth(auth_decl)
        if not resolved["ok"]:
            auth_error = f"凭据不可用（{auth_mode}）：{resolved['error']}"
        # 引用型探活必须用取到的真值：客户端配置里写的是引用，探活若不带 token
        # 就会把「能连通的端点」判死。
        auth_decl = {**resolve_auth_fields(auth_decl), "evaluated_token": resolved["token"]}

    # 允许探测「尚未入库」的端点：GUI 在「添加端点」表单里点测试时，端点还没写入
    # 端点库，唯一标识 key 自然查不到。此时用命令行内联的 url / command / transport
    # 组装成临时条目探测；查得到就用库里的存量条目。
    transport = getattr(args, "endpoint_transport", None) or (entry or {}).get("transport", "streamable-http")
    url = getattr(args, "endpoint_url", None) or (entry or {}).get("url", "")
    command = getattr(args, "endpoint_command", None) or (entry or {}).get("command", "")
    if auth_mode != "token":
        token = ""
    else:
        token = getattr(args, "endpoint_auth_token", None) or (entry or {}).get("auth_token", "")
    name = getattr(args, "endpoint_name", None) or (entry or {}).get("name", "") or key

    # 既没有存量条目、又没有内联的 url/command 可探测，才判定为「不存在」。
    if not entry and not (url or command):
        print(json.dumps({"ok": False, "error": f"端点 {key!r} 不存在"}, ensure_ascii=False))
        return 2

    resolved_token = auth_decl.get("evaluated_token", "") if auth_mode != "token" else token
    if auth_error:
        # 凭据取不到时不去连：报 401 只会把人引向「token 过期」这个错误猜想。
        result = {"initialize_ok": False, "tools_list_ok": False, "tool_names": [],
                  "error": auth_error}
    elif transport == "stdio":
        if not command:
            result = {"initialize_ok": False, "tools_list_ok": False, "tool_names": [],
                      "error": "stdio 端点缺少 command"}
        else:
            result = probe_mcp("", transport="stdio", command=command, token=resolved_token or None)
    else:
        if not url:
            result = {"initialize_ok": False, "tools_list_ok": False, "tool_names": [],
                      "error": "streamable-http 端点缺少 URL"}
        else:
            result = probe_mcp(url, token=resolved_token if resolved_token else None)
    result["endpoint_key"] = key
    result["endpoint_name"] = name
    result["transport"] = transport
    result["auth_mode"] = auth_mode
    result["ok"] = result.get("initialize_ok", False) and result.get("tools_list_ok", False)
    print(json.dumps(result, ensure_ascii=False))
    return 0 if result["ok"] else 1


def _run_auth_secret_status(args, config, config_path) -> int:
    """只读：报告端点凭据来源、是否取得到、脱敏值；绝不回显明文。

    为什么需要它：``auth_mode=env`` 在 GUI 里最容易踩坑 —— 应用由 launchd 启动，
    读不到 ``~/.zshrc`` 里 export 的变量。用户会看到「明明配了却说没有 token」。
    本命令同时检查「当前进程环境里有没有同名变量」，把「配了但读不到」与
    「根本没配」分开报。
    """
    import os as _os

    from auth_secret import describe_auth, keychain_entry_exists, keychain_supported

    requested = args.auth_secret_status
    entries = endpoint_entries(config)
    if requested != "all":
        entries = [e for e in entries if e.get("key") == requested]
        if not entries:
            print(f"  ❌ 端点 {requested!r} 不存在（用 --auth-secret-status all 查看全部）")
            return 2
    # --check-credential：真的去读一次（钥匙串可能弹授权）。默认不读，见
    # auth_secret.describe_auth 的说明。
    check = bool(getattr(args, "check_credential", False))
    from auth_secret import injection_hint
    from mcp_fixer import _derived_env_name

    reports = []
    for entry in entries:
        status = describe_auth(entry, check=check)
        status["endpoint_key"] = entry.get("key", "")
        # 引用型：客户端配置里拿到的是 ${env:VAR}，必须知道 VAR 叫什么、怎么注入。
        # env 模式用端点声明的名字；其余用派生名（与 --fix-mcp 写入时同源）。
        if status["mode"] != "token":
            var = status["source"] if status["mode"] == "env" else _derived_env_name(entry)
            status["env_var"] = var
            status["injection_hint"] = injection_hint(status["mode"], var)
        # 额外的诊断：钥匙串条目是否存在（读元数据，不会弹授权）
        if status["mode"] == "keychain" and keychain_supported():
            status["entry_exists"] = keychain_entry_exists(
                str(entry.get("auth_keychain") or ""),
                str(entry.get("auth_keychain_account") or ""),
            )
        if status["mode"] == "env":
            name = str(entry.get("auth_token_env") or "")
            # 与探活同一条读取路径（os.environ），避免「状态说可用、探活说不可用」
            status["process_env_set"] = bool(name and _os.environ.get(name))
        reports.append(status)

    as_json = getattr(args, "format", None) == "json"
    wants_all = requested == "all"
    payload = reports if wants_all else reports[0]
    if as_json:
        print(json.dumps({"kind": "auth-secret-status", "endpoints": reports}
                         if wants_all else payload, ensure_ascii=False, indent=2))
        return 0
    print("\n  端点凭据来源:")
    print("  " + "-" * 62)
    for report in reports:
        if not report["configured"]:
            state = "⚠️ 未配置"
        elif report["available"] and report.get("checked"):
            state = "✅ 已读取并验证"
        elif report["available"]:
            state = "✅ 可用（未读取内容）"
        else:
            state = "❌ 取不到"
        print(f"    - {report['endpoint_key']}: mode={report['mode']} "
              f"source={report['source'] or '-'} {state}"
              + (f" masked={report['masked']}" if report["masked"] else ""))
        if report.get("error"):
            print(f"        原因：{report['error']}")
        if "entry_exists" in report:
            print(f"        钥匙串条目存在：{'是' if report['entry_exists'] else '否'}")
        if report["mode"] == "env" and not report.get("process_env_set"):
            print(f"        提示：环境变量 {report['source']} 在当前进程里为空。"
                  "GUI 由 launchd 启动，读不到 shell profile 里的 export；"
                  "改用 keychain / file 来源或把变量写进客户端自身配置。")
        if report.get("injection_hint"):
            print(f"        客户端需要的变量：{report.get('env_var')}"
                  f"（支持根 env 块的客户端由 --fix-mcp 自动写入；其余需自行注入）")
            print(f"        注入示例：{report['injection_hint']}")
    if not check:
        print("\n  提示：默认不读取凭据内容（读取钥匙串会弹系统授权）。"
              "加 --check-credential 真正取一次并验证。")
    print("")
    return 0 if all(r["available"] or not r["configured"] for r in reports) else 1


def _run_set_auth_secret(args, config, config_path) -> int:
    """写操作：把凭据存进端点声明的来源（目前支持 keychain / file）。

    明文只在**本次进程内**出现，命令行参数 → 存储介质，不进端点库、不进日志。
    ``env`` 来源没有「存储」这一步（环境变量由用户的 shell / 客户端配置管理），
    因此明确拒绝，避免用户以为我们替他写了 shell profile。
    """
    import os as _os

    from auth_secret import keychain_delete, keychain_supported, keychain_write

    key = args.set_auth_secret
    entry = next((e for e in endpoint_entries(config) if e.get("key") == key), None)
    if entry is None:
        print(f"  ❌ 端点 {key!r} 不存在")
        return 2
    mode = str(getattr(args, "endpoint_auth_mode", None) or entry.get("auth_mode") or "token").strip().lower()
    secret = getattr(args, "endpoint_auth_token", "")
    secret = "" if secret is None else str(secret).strip()

    if mode == "keychain":
        service = getattr(args, "endpoint_auth_keychain", None) or entry.get("auth_keychain") or ""
        account = (
            getattr(args, "endpoint_auth_keychain_account", None)
            or entry.get("auth_keychain_account")
            or ""
        )
        if not service:
            print("  ❌ 未指定钥匙串服务名（--endpoint-auth-keychain 或端点已存的 auth_keychain）")
            return 2
        if not keychain_supported():
            print("  ❌ 当前平台不支持钥匙串写入（仅 macOS / Linux Secret Service）")
            return 2
        try:
            if secret:
                keychain_write(service, secret, account)
                print(f"  ✅ 已写入钥匙串：服务 {service!r}（账户 {account or _os.environ.get('USER','当前用户')}）")
            else:
                keychain_delete(service, account)
                print(f"  ✅ 已从钥匙串删除：服务 {service!r}")
        except (RuntimeError, ValueError) as exc:
            print(f"  ❌ {exc}")
            return 2
        return 0

    if mode == "file":
        path = getattr(args, "endpoint_auth_file", None) or entry.get("auth_file") or ""
        if not path:
            print("  ❌ 未指定凭据文件路径（--endpoint-auth-file 或端点已存的 auth_file）")
            return 2
        path = _os.path.expanduser(path)
        if not secret:
            try:
                _os.unlink(path)
                print(f"  ✅ 已删除凭据文件 {path}")
            except FileNotFoundError:
                print(f"  ℹ️ 凭据文件不存在：{path}")
            except OSError as exc:
                print(f"  ❌ 删除失败：{exc}")
                return 2
            return 0
        try:
            _os.makedirs(_os.path.dirname(path) or ".", exist_ok=True)
            # 0600：凭据文件不允许同机其它用户读。用 os.open 显式带权限创建，
            # 避免「先按默认权限创建再 chmod」的窗口期。
            fd = _os.open(path, _os.O_WRONLY | _os.O_CREAT | _os.O_TRUNC, 0o600)
            with _os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(secret + "\n")
            _os.chmod(path, 0o600)
        except OSError as exc:
            print(f"  ❌ 写入凭据文件失败：{exc}")
            return 2
        print(f"  ✅ 已写入凭据文件 {path}（0600）")
        return 0

    if mode == "env":
        print("  ❌ auth_mode=env 的凭据由环境变量提供，本命令不代写 shell profile。\n"
              "     请在客户端自身的启动环境里 export 该变量，或用 --set-auth-secret "
              "配合 --endpoint-auth-mode keychain 改存钥匙串。")
        return 2
    print("  ❌ auth_mode=token 的明文由 --endpoint-auth-token 管理，不走本命令")
    return 2


def _run_attach_endpoints(args, config, config_path) -> int:
    client = getattr(args, "client", None)
    if not client:
        print("  ❌ --attach-endpoints 需要配合 --client <客户端名>")
        return 2
    raw = args.attach_endpoints
    endpoints = [part.strip() for part in raw.split(",") if part.strip()] if raw else []
    # 校验引用的端点存在
    available = set(list_profiles(config))
    for key in endpoints:
        if key not in available:
            print(f"  ❌ 端点 {key!r} 不存在；可用: {sorted(available)}")
            return 2
    result = store_set_client_attach(config, client, endpoints, dry_run=args.dry_run)
    _print_store_result(result)
    return 0 if result["status"] in ("ok", "dry-run") else 2


def _run_shared_rules(args) -> int:
    """共享约束块：读 / 写配置，以及同步进各 Agent 的约束文件。

    用户需求（2026-11-11）：「配置一个需要在所有 Agent 中增加的约束内容，然后
    通过同步管理（和 skill 一样）检查每一个 Agent 是否都拥有这个约束内容；
    没有的话可以强制更新进去」。

    写入用一对标记包住内容，只替换标记块——约束文件里还有用户自己的规则，
    整体覆盖会把它们冲掉。``--shared-rules-apply`` 逐客户端、逐路径执行，
    部分失败也如实回报，不合并成一个总数。
    """
    import json

    import rules_shared

    as_json = str(getattr(args, "format", "text") or "text").lower() == "json"

    if getattr(args, "shared_rules_toggle", None):
        client, flag = args.shared_rules_toggle
        enabled = str(flag).lower() in ("on", "true", "1", "yes")
        res = rules_shared.set_client_enabled(client, enabled)
        print(json.dumps(res, ensure_ascii=False) if as_json
              else (f"✅ {client}：{'参与' if enabled else '不参与'}共享约束同步"
                    if res.get("ok") else f"❌ {res.get('reason')}"))
        return 0 if res.get("ok") else 2

    if getattr(args, "shared_rules_get", False):
        body = rules_shared.read_content()
        payload = {"ok": True, "content": body,
                   "bytes": len(body.encode("utf-8")), "path": rules_shared.content_path()}
        print(json.dumps(payload, ensure_ascii=False, indent=2) if as_json
              else (body if body.strip() else "（共享约束内容为空）"))
        return 0

    if getattr(args, "shared_rules_set", None) is not None:
        text = args.shared_rules_set
        # 允许 @file 形式，避免命令行里塞超长正文
        if text.startswith("@"):
            try:
                text = open(text[1:], "r", encoding="utf-8").read()
            except OSError as exc:
                print(json.dumps({"ok": False, "reason": f"读取失败：{exc}"}, ensure_ascii=False)
                      if as_json else f"❌ 读取失败：{exc}")
                return 2
        res = rules_shared.write_content(text)
        print(json.dumps(res, ensure_ascii=False) if as_json
              else (f"✅ 已保存共享约束（{res.get('bytes', 0)} B）" if res.get("ok")
                    else f"❌ {res.get('reason')}"))
        return 0 if res.get("ok") else 2

    if getattr(args, "shared_rules_audit", False):
        payload = rules_shared.audit()
        if as_json:
            print(json.dumps(payload, ensure_ascii=False))
            return 0
        s_ = payload["summary"]
        print(f"  共享约束块（{payload['content_bytes']} B, {payload['digest']}）")
        print(f"  {s_['clients']} 个客户端：已同步 {s_['current']} · 内容过期 {s_['stale']} · "
              f"缺失 {s_['absent']} · 文件不存在 {s_['missing']} · 目录跳过 {s_['dir']}")
        for row in payload["rows"]:
            mark = {"current": "✅", "stale": "🟡", "absent": "⬜", "missing": "⬜", "dir": "➖"}.get(row["state"], "?")
            off = "" if row.get("enabled", True) else "  （已关闭同步）"
            print(f"    {mark} {row['name']:<20} {row['state']}{off}")
        return 0

    targets = getattr(args, "shared_rules_apply", None)
    if not rules_shared.read_content().strip():
        payload = {"ok": False, "reason": "共享内容为空，先 --shared-rules-set 写内容"}
        print(json.dumps(payload, ensure_ascii=False) if as_json else f"❌ {payload['reason']}")
        return 2

    body = rules_shared.read_content()
    if targets:
        names = [t for t in targets if t]
    else:
        # 不指定客户端 = 所有「已有约束文件」的客户端（文件不存在的由用户显式点名再建）
        names = [row["name"] for row in rules_shared.audit(body)["rows"]
                 if row["state"] != "missing" and row.get("enabled", True)]
    results = [rules_shared.apply_client(n, body, dry_run=bool(getattr(args, "dry_run", False)))
               for n in names]
    ok = all(r.get("ok") for r in results)
    payload = {"ok": ok, "applied": results}
    if as_json:
        print(json.dumps(payload, ensure_ascii=False))
    else:
        for r in results:
            mark = "✅" if r.get("ok") else "❌"
            print(f"  {mark} {r.get('client', '?')}：{r.get('changed', 0)} 处更新 {r.get('reason', '')}")
    return 0 if ok else 2


def _run_tool_path_commands(args) -> int:
    """路径覆盖的读写（--set-tool-path / --reset-tool-path / --list-tool-paths）。

    背景（2026-11-10 用户反馈）：内置注册表的路径是厂商默认值，本机装到别处时
    用户没有任何修正入口。覆盖层写进 ``data/local_overrides.yaml`` 的
    ``tool_paths`` 段，``register_mainstream_tools()`` 会把它叠在注册表之上。
    """
    import json

    from tool_path_overrides import (
        FIELD_NAMES,
        load_tool_paths,
        reset_tool_path,
        set_tool_path,
    )

    as_json = str(getattr(args, "format", "text") or "text").lower() == "json"

    if getattr(args, "set_tool_path", None):
        tool, field, value = args.set_tool_path
        if field not in FIELD_NAMES:
            payload = {"ok": False, "reason": f"不支持的字段 {field}",
                       "fields": FIELD_NAMES}
        else:
            payload = set_tool_path(tool, field, value)
            payload["fields"] = FIELD_NAMES
        print(json.dumps(payload, ensure_ascii=False) if as_json
              else (f"✅ {tool}.{field} = {value}" if payload.get("ok")
                    else f"❌ {payload.get('reason')}"))
        return 0 if payload.get("ok") else 2

    if getattr(args, "reset_tool_path", None):
        values = args.reset_tool_path
        tool = values[0]
        field = values[1] if len(values) > 1 else None
        payload = reset_tool_path(tool, field)
        print(json.dumps(payload, ensure_ascii=False) if as_json
              else (f"✅ 已清除 {tool}" + (f".{field}" if field else "")
                    if payload.get("ok") else f"❌ {payload.get('reason')}"))
        return 0 if payload.get("ok") else 2

    overrides = load_tool_paths()
    if as_json:
        print(json.dumps({"ok": True, "overrides": overrides,
                          "fields": FIELD_NAMES}, ensure_ascii=False))
        return 0
    if not overrides:
        print("  当前没有路径覆盖（全部使用内置注册表的默认值）")
        print(f"  可覆盖字段：{', '.join(FIELD_NAMES)}")
        return 0
    print(f"  路径覆盖：{len(overrides)} 个工具")
    for tool, fields in sorted(overrides.items()):
        for field, value in fields.items():
            shown = value if isinstance(value, str) else ", ".join(value or [])
            print(f"    · {tool:<22} {field:<16} {shown}")
    return 0


def _run_rules(args) -> int:
    """约束文件出口（v0.37.7）：列出 / 读取 / 写回各客户端的主要规则文件。

    不同客户端的规则文件不同（Claude Code 的 ``CLAUDE.md``、Codex 的
    ``AGENTS.md``、Cursor 的 ``.cursor/rules/`` 目录……）。路径只认注册表里
    显式声明的 ``rules_paths``，不猜。
    """
    from pathlib import Path as _Path

    import rules_files as rf

    want_json = getattr(args, "format", None) == "json"
    index = int(getattr(args, "rules_index", 0) or 0)

    if getattr(args, "list_rules", False):
        payload = rf.discover()
        if want_json:
            print(json.dumps(payload, ensure_ascii=False, indent=2))
            return 0
        summary = payload["summary"]
        print(f"\n  约束文件：{summary['clients']} 个客户端有约定"
              f"（{summary['declared']} 个路径），{summary['configured']} 个已配置\n")
        for row in payload["rows"]:
            for item in row["paths"]:
                mark = "✓" if item["exists"] else "·"
                if item["kind"] == "dir":
                    detail = f"目录 · {item['files']} 个文件"
                elif item["kind"] == "file":
                    detail = f"{item['lines']} 行 · {item['size']} B · {item['mtime']}"
                else:
                    detail = "未配置"
                print(f"    {mark} {row['name']:<18} {item['path']:<52} {detail}")
        return 0

    if getattr(args, "read_rules", None):
        res = rf.read_rules(args.read_rules, index)
        if want_json:
            print(json.dumps(res, ensure_ascii=False, indent=2))
            return 0 if res.get("ok") else 2
        if not res.get("ok"):
            print(f"  ❌ {res.get('reason')}")
            return 2
        print(f"\n  {res['client']} · {res['path']}")
        if res["kind"] == "dir":
            for name in res.get("files") or []:
                print(f"    · {name}")
        elif res["kind"] == "missing":
            print("    （文件不存在，可在界面新建）")
        else:
            if res.get("truncated"):
                print(f"    （超过 {rf.MAX_PREVIEW_BYTES} 字节，仅显示前部分）")
            print(res["content"])
        return 0

    client = args.write_rules
    source = getattr(args, "rules_file", None)
    inline = getattr(args, "rules_content", None)
    if source:
        try:
            content = _Path(source).read_text(encoding="utf-8")
        except OSError as exc:
            print(f"  ❌ 读取内容文件失败：{exc}")
            return 2
    elif inline is not None:
        content = inline
    else:
        print("  ❌ --write-rules 需要 --rules-file <内容文件> 或 --rules-content <文本>")
        return 2
    res = rf.write_rules(client, content, index)
    if want_json:
        print(json.dumps(res, ensure_ascii=False, indent=2))
    elif res.get("ok"):
        print(f"  ✅ 已写入 {res['path']}（{res['bytes']} 字节）")
        if res.get("backup"):
            print(f"      备份：{res['backup']}")
    else:
        print(f"  ❌ {res.get('reason')}")
    return 0 if res.get("ok") else 1


def _run_list_mcp_inventory(args, config, config_path) -> int:
    """Read-only: per-client MCP entry dump + classification (需求 ③a 自动识别)."""
    try:
        validate_attachment(config)
    except Exception as exc:
        print(f"  ❌ 挂载校验失败: {exc}")
        return 2
    endpoints = endpoint_entries(config)
    # profile 级 legacy_names 与各 tool 级 legacy_names 并集（与检查模型同语义）。
    profile_legacy: set = set()
    for entry in endpoints:
        for ln in entry.get("legacy_names", []) or []:
            profile_legacy.add(ln)
    print("\n  MCP 清单（每客户端已配置的全部 MCP 条目）:")
    for tool in config.get("mcp_tools", []) or []:
        name = tool.get("name", "Unknown")
        legacy = sorted(profile_legacy | set(tool.get("legacy_names", []) or []))
        entries = inventory_client(
            tool,
            endpoint_entries=endpoints,
            legacy_names=legacy,
            # 统一端点 key：用 unified_name 别名写入的条目要能关联回其端点。
            canonical_endpoint_key=config.get("active_profile"),
        )
        if not entries:
            print(f"    [{name}]（未读到 MCP 条目）")
            continue
        print(f"    [{name}]")
        for entry in entries:
            mark = {"attached": "✅", "legacy": "⚠️ ", "unmanaged": "❓"}.get(
                entry.classification, "  "
            )
            target = entry.url or (entry.command or "")
            print(f"      {mark} {entry.classification:<9} {entry.key}: {target}")
    print("")
    return 0


def _run_management(args, config, config_path) -> int:
    """输出三栏管理台管理快照 JSON（stage-5 P5，只读）。

    **不探活**（v0.24.0 复审后修正）：管理台审计只回答「配置是否正确」。
    端点连通性是运行时状态，属**独立的连通性检查**职责，见 ``--endpoint-status``。
    这样刷新管理台不再为不可达端点等待超时，页面颜色也不再由端口通断决定。
    """
    try:
        payload = build_management_snapshot(
            config,
            config_path=config_path,
            live_probe=False,
            auto_discover=getattr(args, "discover", None),
            # 「操作后只刷新该操作产生的内容」：--only 让本次只构建受影响的那一块，
            # 不重跑整份审计。None/空 = 全量，行为与加此参数前完全一致。
            only=getattr(args, "only", None),
        )
    except Exception as exc:
        print(json.dumps({"kind": "management", "error": str(exc)}, ensure_ascii=False))
        return 2
    print(json.dumps(payload, ensure_ascii=False, indent=2))
    return 0


def _run_endpoint_status(args, config, config_path) -> int:
    """单独检查端点连通性（真探活）——**与配置审计完全无关**。

    用户要求：审计只判配置是否正确，端口是否正常应单独检查。所以这条命令：

    - 只做一件事：对已配置端点发起一次真探活，输出「端点状态」；
    - **不参与**审计结论，也**不影响**审计退出码；
    - 退出码只反映连通性：``failed`` → 1，``ok``/``not_run`` → 0，
      便于脚本/CI 按需单独判定「端点是否活着」。

    支持 ``--format json``（默认 table），``--profile`` 指定端点。
    """
    from mcp_endpoint_status import (
        all_endpoints_exit_code,
        build_all_endpoints_status,
        build_endpoint_status,
        endpoint_exit_code,
        status_lines,
        status_summary,
    )

    # v0.30.0（用户产品反馈）：无 --profile 时检查**端点库全部端点**——
    # 概览页的「整体检查」不应具体到某个活动端点；--profile 保留单端点模式。
    if not getattr(args, "profile", None):
        try:
            status = build_all_endpoints_status(config)
        except Exception as exc:
            print(json.dumps(
                {"kind": "endpoint-status-all", "error": str(exc)}, ensure_ascii=False,
            ) if getattr(args, "format", None) == "json"
                else f"端点状态检查失败: {exc}")
            return 2
        if getattr(args, "format", None) == "json":
            print(json.dumps(status, ensure_ascii=False, indent=2))
        else:
            s = status["summary"]
            print(f"端点库整体检查：{s['total']} 个端点，{s['ok']} 个连通，{s['failed']} 个不通")
            for ep in status["endpoints"]:
                state = ep.get("state")
                mark = "✓" if state == "ok" else "✗"
                err = f"（{ep.get('error')}）" if ep.get("error") else ""
                print(f"  {mark} {ep['endpoint']['name']}: {state} {ep.get('elapsed_ms', 0)}ms{err}")
        return all_endpoints_exit_code(status)

    try:
        status = build_endpoint_status(config, endpoint_key=getattr(args, "profile", None))
    except Exception as exc:
        print(json.dumps(
            {"kind": "endpoint-status", "error": str(exc)}, ensure_ascii=False,
        ) if getattr(args, "format", None) == "json"
            else f"端点状态检查失败: {exc}")
        return 2

    if getattr(args, "format", None) == "json":
        print(json.dumps(status, ensure_ascii=False, indent=2))
    else:
        print(status_summary(status))
        print()
        print("\n".join(status_lines(status)))
    return endpoint_exit_code(status)


def _run_version(args, config, config_path) -> int:
    """只读输出应用版本信息（X.Y.Z + build），供「关于」页。"""
    from app_info import read_app_info

    print(json.dumps(read_app_info(), ensure_ascii=False, indent=2))
    return 0


def _run_add_client(args, config, config_path) -> int:
    """写操作：手动添加客户端到 discovered 持久化（stage-5 P7 / FEAT-1 MCP 字段）。"""
    mcp_attach = getattr(args, "client_mcp_attach", None)
    app_bundle = getattr(args, "client_app_bundle", None)
    command = getattr(args, "client_command", None)
    config_paths = getattr(args, "client_config_paths", None)
    install = {}
    if app_bundle or command or config_paths:
        install = {
            "app_bundles": [app_bundle] if app_bundle else [],
            "commands": [command] if command else [],
            "config_paths": [p.strip() for p in config_paths.split(",")] if config_paths else [],
        }
    result = add_discovered_client(
        args.add_client,
        skills_path=getattr(args, "client_skills_path", None),
        client_type=getattr(args, "client_type", None),
        config_path=getattr(args, "client_config_path", None),
        mcp_format=getattr(args, "client_mcp_format", None),
        mcp_key_path=getattr(args, "client_mcp_key_path", None),
        mcp_attach=[k.strip() for k in mcp_attach.split(",")] if mcp_attach else None,
        install=install or None,
        dry_run=args.dry_run,
    )
    _print_store_result(result)
    return 0 if result["status"] in ("ok", "dry-run", "unchanged") else 2


def _run_update_client(args, config, config_path) -> int:
    """写操作：更新已注册客户端的安装证据/目录设置（「编辑客户端」）。"""
    from config_store import update_discovered_client

    def _split(value):
        return [p.strip() for p in value.split(",")] if value else None

    result = update_discovered_client(
        args.update_client,
        app_bundles=_split(getattr(args, "app_bundles", None)),
        commands=_split(getattr(args, "commands", None)),
        config_paths=_split(getattr(args, "config_paths", None)),
        skills_path=getattr(args, "skills_path", None),
        mcp_config_path=getattr(args, "mcp_config_path", None),
        scan_dir=getattr(args, "scan_dir", None),
        dry_run=args.dry_run,
    )
    _print_store_result(result)
    return 0 if result["status"] in ("ok", "dry-run", "unchanged") else 2


def _run_add_defaults(args, config, config_path) -> int:
    """写操作：一键「默认添加」主流 IDE/Agent（整改）。"""
    from config_store import add_default_clients

    result = add_default_clients(dry_run=args.dry_run)
    if args.dry_run:
        print(f"[dry-run] 将默认添加 {result['total']} 个主流 IDE/Agent，新增 {result['added']}")
        for r in result["results"]:
            print(f"  - {r['name']}: {r['status']}")
    else:
        print(f"已默认添加 {result['added']} 个（跳过已存在 {result['unchanged']} 个，共 {result['total']} 个）")
    return 0


def _run_set_unified_dir(args, config, config_path) -> int:
    """写操作：写入 config.yaml 的 unified_skills_dir（stage-5 P7）。"""
    result = store_set_unified_dir(args.set_unified_dir, config_path=config_path, dry_run=args.dry_run)
    _print_store_result(result)
    return 0 if result["status"] in ("ok", "dry-run", "unchanged") else 2


def _unified_dir_from(args, config) -> str:
    """Resolve the operative unified skills dir for skill-level file ops."""
    return args.unified_dir or config.get("unified_skills_dir") or "~/.skills-manager/skills"


def _print_skill_op(result) -> None:
    status = result.get("status", "error")
    icon = {"ok": "  ✅", "dry-run": "  🔍", "unchanged": "  ⏭️ "}.get(status, "  ❌ ")
    print(f"{icon} {status}: {result.get('message', '')}")
    for step in result.get("steps") or []:
        print(f"      [{step.get('status', '?')}] {step.get('step')}: {step.get('message', '')}")
    if result.get("backup"):
        print(f"      备份: {result['backup']}")
    if result.get("path") and status in ("ok", "dry-run"):
        print(f"      位置: {result['path']}")


def _run_skill_backup(args, config, config_path) -> int:
    from skill_ops import backup_skill

    result = backup_skill(_unified_dir_from(args, config), args.backup_skill, dry_run=args.dry_run)
    _print_skill_op(result)
    return 0 if result["status"] in ("ok", "dry-run") else 2


def _run_skill_export(args, config, config_path) -> int:
    from skill_ops import export_skill

    result = export_skill(_unified_dir_from(args, config), args.export_skill, dry_run=args.dry_run)
    _print_skill_op(result)
    return 0 if result["status"] in ("ok", "dry-run") else 2


def _run_skill_rename(args, config, config_path) -> int:
    from skill_ops import rename_skill_meta

    if not (args.new_name or args.new_description):
        print("  ❌ --rename-skill 需要配合 --new-name 或 --new-description")
        return 2
    result = rename_skill_meta(
        _unified_dir_from(args, config),
        args.rename_skill,
        new_name=args.new_name,
        new_description=args.new_description,
        dry_run=args.dry_run,
    )
    _print_skill_op(result)
    return 0 if result["status"] in ("ok", "dry-run", "unchanged") else 2


def _run_skill_delete(args, config, config_path) -> int:
    from skill_ops import soft_delete_skill
    from skill_state import invalidate_repo_skill_names

    result = soft_delete_skill(_unified_dir_from(args, config), args.delete_skill, dry_run=args.dry_run)
    # 软删除把技能目录移入 _trash/，仓库清单已变；repo_skill_names 带进程内缓存，
    # 同进程内后续枚举（如紧随其后的校验/矩阵）必须看到最新清单。dry-run 未动盘。
    if result["status"] == "ok":
        invalidate_repo_skill_names()
        from skill_market import invalidate_check_cache
        invalidate_check_cache()
    _print_skill_op(result)
    return 0 if result["status"] in ("ok", "dry-run") else 2


def _run_prune_skill_lock(args) -> int:
    """清理来源登记表里「统一库已无目录」的残留登记（写操作，支持 --dry-run）。

    这是「检查更新」弹框里那句「可在技能行删除」的正确出口：残留行在技能表
    里根本不渲染（列表按磁盘目录生成），``--delete-skill`` 又要求目录存在，
    所以必须由登记表自己提供清理入口。
    """
    from skill_market import invalidate_check_cache, prune_missing_registrations

    result = prune_missing_registrations(dry_run=bool(getattr(args, "dry_run", False)))
    # 清理成功后必须让「检查更新」的缓存失效（v0.47.1）。
    # 缓存 TTL 1 小时，不清的话用户清理完立刻点「检查更新」，命中的还是清理前
    # 的快照 —— missing 仍显示 N，看起来像「清理没生效」（用户实测反馈）。
    if result["status"] == "ok" and result.get("removed"):
        invalidate_check_cache()
    if getattr(args, "format", None) == "json":
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0 if result["status"] in ("ok", "dry-run", "nothing-to-prune") else 2

    status = result["status"]
    icon = {"ok": "  ✅", "dry-run": "  🔍", "nothing-to-prune": "  ⏭️ "}.get(status, "  ❌ ")
    print(f"{icon} {status}: {result['message']}")
    if result.get("names"):
        shown = result["names"][:10]
        print(f"      待清理 {len(result['names'])} 条：{', '.join(shown)}"
              + (" …" if len(result["names"]) > len(shown) else ""))
    if result.get("backup"):
        print(f"      备份: {result['backup']}")
    return 0 if status in ("ok", "dry-run", "nothing-to-prune") else 2


def _run_merge_skills(args, config, config_path) -> int:
    """写操作：按整理建议执行合并（FEAT-12）。

    执行前由 core.skill_merge_exec 重算判据，拒绝照过期建议动盘。
    """
    import json as _json

    from skill_merge_exec import merge_all, merge_group

    unified = _unified_dir_from(args, config)
    fold_raw = (getattr(args, "merge_fold", None) or "").strip()

    if fold_raw == "all":
        result = merge_all(skills_dir=unified, dry_run=args.dry_run)
    else:
        fold = [x for x in fold_raw.split(",") if x.strip()]
        result = merge_group(
            getattr(args, "merge_keep", None) or "",
            fold,
            skills_dir=unified,
            dry_run=args.dry_run,
        )

    if result.get("status") == "ok":
        from skill_market import invalidate_check_cache
        invalidate_check_cache()
    if getattr(args, "format", None) == "json":
        print(_json.dumps(result, ensure_ascii=False))
    else:
        _print_skill_op(result)
    return 0 if result.get("status") in ("ok", "dry-run") else 2


def _run_remove_client(args, config, config_path) -> int:
    """写操作：移除客户端（本机停用 + 残留配置 + skills 链接）。

    已安装（有 app/cli）拒绝；config_only / 未安装的客户端移除 discovered 条目、
    在本机 overlay 记录停用（不删 trunk 共享注册表）、删除残留配置文件与 skills 软链接。
    """
    from config_store import remove_managed_client

    result = remove_managed_client(config, args.remove_client, dry_run=args.dry_run)
    status = result.get("status", "error")
    icon = {"ok": "  ✅", "dry-run": "  🔍", "unchanged": "  ⏭️ ", "skip": "  ⏭️ ", "error": "  ❌"}.get(status, "  ⚠️ ")
    print(f"{icon} {status}: {result.get('message', '')}")
    for step in result.get("steps") or []:
        mark = {"ok": "✓", "dry-run": "?", "error": "x"}.get(step.get("status"), "?")
        print(f"      [{mark}] {step.get('step')}: {step.get('message', '')}")
    backup = result.get("backup")
    if backup:
        print(f"      备份: {backup}")
    return 0 if status in ("ok", "dry-run", "unchanged", "skip") else 2


def _run_cleanup_config(args, config, config_path) -> int:
    """写操作：移除 config_only / 未安装客户端（本机停用 + 删残留配置）。

    用户语义「清理 = 删除」：从 discovered_tools.yaml 移除条目、在本机 overlay 记录
    停用（不删 trunk 共享注册表），再删除残留配置文件（带备份）。已安装（有 app/cli）
    的客户端拒绝删除。
    """
    from config_store import remove_managed_client

    if not getattr(args, "client", None):
        print("  ❌ --cleanup-config 需要配合 --client <名称> 指定目标客户端")
        return 2
    result = remove_managed_client(config, args.client, dry_run=args.dry_run)
    status = result.get("status", "error")
    icon = {"ok": "  ✅", "dry-run": "  🔍", "unchanged": "  ⏭️ ", "skip": "  ⏭️ ", "error": "  ❌"}.get(status, "  ⚠️ ")
    print(f"{icon} {status}: {result.get('message', '')}")
    for step in result.get("steps") or []:
        line = f"      [{'?' if step.get('status') == 'dry-run' else ('x' if step.get('status') == 'error' else '✓')}] {step.get('step')}: {step.get('message', '')}"
        print(line)
        for f in step.get("files") or []:
            print(f"          - {f}")
    backup = result.get("backup")
    if backup:
        print(f"      备份: {backup}")
    return 0 if status in ("ok", "dry-run", "unchanged", "skip") else 2


def _print_store_result(result) -> None:
    status = result.get("status", "error")
    icon = {"ok": "  ✅", "dry-run": "  🔍", "unchanged": "  ⏭️ ", "error": "  ❌"}.get(status, "  ⚠️ ")
    print(f"{icon} {status}: {result.get('message', '')} (path={result.get('path') or '—'})")


def _print_mcp_result(result, as_json: bool) -> None:
    """MCP 条目删除 / 清理 / 还原的统一输出。

    ``--format json`` 时输出结构化对象，前端据此判定结果，不再对 stdout 做
    字符串匹配（旧 ``--remove-legacy-mcp`` 保持原有字符串输出不变）。
    """
    if as_json:
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return
    mark = "✅" if result.get("status") in ("updated", "unchanged") else "❌"
    print(f"  {mark} {result.get('message', '')}")
    if result.get("path"):
        print(f"    配置: {result['path']}")
    if result.get("backup"):
        print(f"    备份: {result['backup']}")
    if result.get("attach_updated"):
        print(f"    已同步摘除挂载声明: {', '.join(result['attach_updated'])}")
    for item in result.get("skipped_high_risk") or []:
        print(f"    ⏭️ 跳过高风险: {item['key']}（{item['reason']}）")


def _find_client_tool(config, client_name):
    """按归一化名在有效客户端里查注册表条目。

    与 ``mcp_fixer`` 对 ``--client`` 的既有口径一致：只比客户端名（归一化），
    不匹配 aliases。
    """
    wanted = normalized_name(client_name)
    for tool in effective_tools(config):
        if isinstance(tool, dict) and normalized_name(tool.get("name", "")) == wanted:
            return tool
    return None


def _run_remove_mcp_entry(args, config, config_path) -> int:
    client = getattr(args, "client", None)
    if not client:
        print("  ❌ --remove-mcp-entry 需要配合 --client <客户端名>")
        return 2
    keys = [part.strip() for part in (args.remove_mcp_entry or "").split(",") if part.strip()]
    if not keys:
        print("  ❌ --remove-mcp-entry 需要至少一个条目 key")
        return 2
    result = remove_entries(
        config, client, keys,
        force_high_risk=bool(args.force_high_risk), dry_run=bool(args.dry_run),
    )
    _print_mcp_result(result, getattr(args, "format", None) == "json")
    return 0 if result.get("status") in ("updated", "unchanged", "dry-run") else 2


def _run_remove_mcp_class(args, config, config_path) -> int:
    client = getattr(args, "client", None)
    if not client:
        print("  ❌ --remove-mcp-class 需要配合 --client <客户端名>")
        return 2
    result = remove_class(
        config, client, args.remove_mcp_class,
        include_high_risk=bool(args.include_high_risk), dry_run=bool(args.dry_run),
    )
    _print_mcp_result(result, getattr(args, "format", None) == "json")
    return 0 if result.get("status") in ("updated", "unchanged", "dry-run") else 2


def _run_list_config_backups(args, config, config_path) -> int:
    client = getattr(args, "client", None)
    if not client:
        # v0.30.0（设计 §3.3）：不带 --client 时列**引擎配置三件套**的备份
        # （config.yaml / overlay / discovered_tools）——--import-config 导入前
        # 自动生成的备份此前没有任何列出入口，用户无从得知备份在哪。
        from config_store import _overlay_target
        from config_porter import _discovered_file
        targets = [
            ("config.yaml", os.path.normpath(config_path)),
            ("overlay", _overlay_target(config_path)),
            ("discovered_tools", _discovered_file()),
        ]
        as_json = getattr(args, "format", None) == "json"
        all_backups = {}
        total = 0
        for label, path in targets:
            backups = list_config_backups(path)
            all_backups[label] = {"path": path, "backups": backups}
            total += len(backups)
            if not as_json:
                print(f"  {label} 的备份（{len(backups)} 个，{path}）:")
                for item in backups:
                    print(f"    {item['mtime_text']}  {item['size']:>8} B  {item['path']}")
        if as_json:
            print(json.dumps({"status": "ok", "scope": "engine-config",
                              "backups": all_backups}, ensure_ascii=False, indent=2))
            return 0
        print(f"  共 {total} 个引擎配置备份（导入/写入前自动生成；客户端配置备份请加 --client）")
        return 0
    tool = _find_client_tool(config, client)
    if tool is None:
        print(f"  ❌ 未找到客户端 {client}")
        return 2
    backups = list_config_backups(tool.get("config_path", ""))
    if getattr(args, "format", None) == "json":
        print(json.dumps(
            {"status": "ok", "client": client, "config_path": tool.get("config_path", ""),
             "backups": backups}, ensure_ascii=False, indent=2))
        return 0
    print(f"  {client} 的配置备份（{len(backups)} 个）:")
    for item in backups:
        print(f"    {item['mtime_text']}  {item['size']:>8} B  {item['path']}")
    return 0


def _run_restore_config_backup(args, config, config_path) -> int:
    client = getattr(args, "client", None)
    if not client:
        print("  ❌ --restore-config-backup 需要配合 --client <客户端名>")
        return 2
    tool = _find_client_tool(config, client)
    if tool is None:
        print(f"  ❌ 未找到客户端 {client}")
        return 2
    result = restore_config_backup(tool, args.restore_config_backup, dry_run=bool(args.dry_run))
    _print_mcp_result(result, getattr(args, "format", None) == "json")
    return 0 if result.get("status") in ("updated", "dry-run") else 2


def _run_single_profile_snapshot(args, config, config_path) -> int:
    """Machine-readable single-profile snapshot (phase 3 §14.A / P2).

    Same JSON/CSV shape as ``--all-profiles`` (a one-element ``results`` list) so
    the single-profile GUI view and CI assertions consume one contract. Only
    ``json``/``csv``/``md`` reach this path; ``table`` keeps the legacy 11-phase
    human report.
    """
    fmt = getattr(args, "format", None) or "json"
    try:
        bundle = load_profile(config, getattr(args, "profile", None), config_path=config_path)
    except Exception as e:
        print(f"  ❌ profile 加载失败: {e}")
        return 2
    name = bundle["name"]
    profile = bundle["profile"]

    try:
        scan_result = run_scan(config_path=config_path, auto_discover=args.discover)
        result = check_agents(
            config, scan_result, live_probe=True, profile=profile, endpoint_key=name
        )
    except Exception as e:
        print(f"  ❌ 审计失败: {e}")
        return 2

    ok = result_ok(
        result, strict_skill_state=getattr(args, "strict_skill_state", False)
    )
    results = [{"profile": name, "ok": ok, **result}]
    print(report_all_profiles(results, fmt=fmt, active_profile=name))
    return 0 if ok else 1


def _non_agent_names(config_path) -> set:
    """FEAT-7 口径：声明 non_agent 的客户端（如 CC Switch）不进技能面板。

    它同时管着合并预览（GUI「修复链接」弹窗）的统计与实写：`~/.cc-switch/skills`
    是 CC Switch 自管的挂载点，本工具不代它修链接，也不该计入"总路径"。
    曾因这里漏了过滤，卡片显示 7 条路径而用户实际只有 6 个 IDE/Agent。
    """
    return {normalized_name(t.get("name", ""))
            for t in effective_tools(load_config(config_path))
            if t.get("name") and t.get("non_agent")}


def _drop_non_agent_rows(scan_result, config_path):
    """按 _non_agent_names 口径过滤扫描行。预览与实写共用，杜绝两处不同源。"""
    names = _non_agent_names(config_path)
    if not names:
        return scan_result
    return {**scan_result, "results": [
        r for r in scan_result.get("results", [])
        if normalized_name(r.get("tool_name", "")) not in names
    ]}


def _run_fix_skills_preview(args, config, config_path) -> int:
    """「一键合并预览」机读出口（--fix-skills --format json）。

    聚合三份结构化数据供 GUI 表格渲染：
    - ``scan``     : 全量扫描清单 + 汇总（run_scan）
    - ``changes``  : 变更报告（compute_changes，含上次扫描时间）
    - ``fix``      : 修复计划（fix_all + dry_run，含路径/备份/symlink 操作）

    严格只读：修复计划始终以 dry_run=True 生成（真正写入走 --fix-skills 的
    11 阶段主流程，由 GUI 的「确认实写」按钮触发）。
    """
    tools = effective_tools(load_config(config_path))
    # 与 IDE/Agent 页保持统一（FEAT-7）：只纳入「已安装 / 仅配置」的客户端，
    # 过滤掉 install_state == "none" 的幽灵条目与 non_agent 客户端。
    # 过滤必须发生在 fix_all 之前：修复计划要和表格同源，否则预览显示 N 项、
    # 实写却按另一套口径执行。
    install_by_name = {
        normalized_name(t.get("name", "")): detect_installation(t)["install_state"]
        for t in tools
        if t.get("name")
    }

    try:
        scan_result = run_scan(config_path=config_path, auto_discover=args.discover)
    except Exception as exc:  # 预览失败不得拖垮 GUI
        print(json.dumps({"kind": "fix-skills-preview", "error": str(exc)}, ensure_ascii=False, indent=2))
        return 2

    scan_result = _drop_non_agent_rows(scan_result, config_path)
    scan_results = [
        r for r in scan_result.get("results", [])
        if install_by_name.get(normalized_name(r.get("tool_name", ""))) != "none"
    ]
    scan_result = {**scan_result, "results": scan_results}
    try:
        fix_result = fix_all(scan_result, dry_run=True, client=args.client)
        changes = compute_changes(scan_result)
    except Exception as exc:
        print(json.dumps({"kind": "fix-skills-preview", "error": str(exc)}, ensure_ascii=False, indent=2))
        return 2

    payload = {
        "kind": "fix-skills-preview",
        # 列表项只透传表格必需字段，避免把内部 expanded_path 等冗余字段喂给 GUI
        "scan": {
            "unified_dir": scan_result.get("unified_dir", ""),
            "summary": scan_result.get("summary", {}),
            "results": [
                {
                    "tool_name": r.get("tool_name", ""),
                    "type": r.get("type", ""),
                    "is_installed": bool(r.get("is_installed", False)),
                    "install_state": install_by_name.get(normalized_name(r.get("tool_name", "")), "none"),
                    "path": r.get("path", ""),
                    "expanded_path": r.get("expanded_path", ""),
                    "status": r.get("status", ""),
                }
                for r in scan_results
            ],
        },
        "changes": {
            "first_run": changes.get("first_run", False),
            "last_scan_time": changes.get("last_scan_time", ""),
            "tools_added": changes.get("tools_added", []),
            "tools_removed": changes.get("tools_removed", []),
            "tools_status_changed": changes.get("tools_status_changed", []),
            "summary_changes": changes.get("summary_changes", {}),
        },
        "fix": {
            "total": fix_result.get("total", 0),
            "fixed": fix_result.get("fixed", 0),
            "errors": fix_result.get("errors", 0),
            "dry_run": fix_result.get("dry_run", True),
            "details": fix_result.get("details", []),
        },
    }
    print(json.dumps(payload, ensure_ascii=False, indent=2))
    return 0


# ====================================================================
# 阶段四（按需加载与启停，L5）入口：只读列表 / 只读审计 / 启停写操作。
# 审计通道严格只读（ADR-19）；写操作仅在 --enable-skill / --disable-skill
# 显式触发，并复用 mcp_fixer 备份-原子-校验-回滚范式（ADR-18）。
# ====================================================================


def _stage4_client_skills_dirs(scan_result) -> Dict[str, List[str]]:
    """Map normalized client name -> its scanned skills dirs (installed rows only)."""
    dirs: Dict[str, List[str]] = {}
    for row in scan_result.get("results", []):
        if not row.get("is_installed"):
            continue
        key = normalized_name(row.get("tool_name", ""))
        path = row.get("expanded_path")
        if key and path:
            dirs.setdefault(key, []).append(path)
    return dirs


def _run_list_skill_states(args, config, config_path) -> int:
    """Read-only: print the per-client skill enable/disable matrix (design §7)."""
    try:
        scan_result = run_scan(config_path=config_path, auto_discover=args.discover)
        bundle = load_profile(config, getattr(args, "profile", None), config_path=config_path)
        result = check_agents(config, scan_result, live_probe=False, profile=bundle["profile"])
    except Exception as e:
        print(f"  ❌ 审计失败: {e}")
        return 2

    records = [r for r in result.get("records", []) if r.get("installed")]
    if getattr(args, "client", None):
        wanted = normalized_name(args.client)
        records = [r for r in records if normalized_name(r.get("name", "")) == wanted]
        if not records:
            print(f"  ❌ 客户端 {args.client!r} 未找到或未安装")
            return 2

    skills = sorted({s for r in records for s in (r.get("skill_states") or {})})
    print("")
    print("=" * 78)
    print("  技能启停状态矩阵（L5）")
    print("=" * 78)
    if not records or not skills:
        print("  （无可展示的客户端技能状态：没有已安装客户端或仓库无技能）")
        print("")
        return 0
    name_w = max([len("Skill")] + [len(s) for s in skills]) + 2
    col_widths = [max(len(r["name"]), len("state")) + 2 for r in records]
    header = f"  {'Skill':<{name_w}}" + "".join(
        f"{r['name']:>{w}}" for r, w in zip(records, col_widths)
    )
    print(header)
    print("  " + "-" * (name_w + sum(col_widths)))
    for skill in skills:
        cells = ""
        for record, width in zip(records, col_widths):
            state = (record.get("skill_states") or {}).get(skill, "")
            token = {"enabled": "on", "disabled": "off"}.get(state, "-")
            cells += f"{token:>{width}}"
        print(f"  {skill:<{name_w}}{cells}")
    print("")
    print(f"  （on=enabled off=disabled -=未审计；{len(records)} 个客户端 × {len(skills)} 个仓库技能）")
    print("")
    return 0


def _run_skill_audit(args, config, config_path) -> int:
    """Read-only audit (ADR-19): drift + disable-effective + rollback gate."""
    unified = args.unified_dir or config.get("unified_skills_dir", "~/.skills")
    try:
        scan_result = run_scan(config_path=config_path, auto_discover=args.discover)
        bundle = load_profile(config, getattr(args, "profile", None), config_path=config_path)
        result = check_agents(config, scan_result, live_probe=False, profile=bundle["profile"])
    except Exception as e:
        print(f"  ❌ 审计失败: {e}")
        return 2

    dirs_by_client = _stage4_client_skills_dirs(scan_result)
    drift = result.get("skill_state_drift", [])
    consistent = result.get("summary", {}).get("skill_state_consistent", True)

    ineffective = []
    gates = []
    for record in result.get("records", []):
        if not record.get("installed"):
            continue
        states = record.get("skill_states") or {}
        if not states:
            continue
        client_dirs = dirs_by_client.get(normalized_name(record.get("name", "")), [])
        if not client_dirs:
            continue
        cdir = client_dirs[0]
        native = set(record.get("native_disabled_skills") or [])
        for skill, state in states.items():
            # 原生禁用项由客户端运行时管理：链接仍在属正常，不做残留检查。
            if state == "disabled" and skill not in native and not verify_disable_effective(cdir, unified, skill):
                ineffective.append((record["name"], skill))
        # Rollback-idempotence gate: sandboxed, non-destructive; proves the
        # client's toggle mechanism is reversible (design §6.2 step 4).
        if record.get("skill_link_form") == "per_skill" and states:
            first_skill = sorted(states)[0]
            tool = {"name": record["name"], "skills_paths": [cdir], "fix_supported": True}
            gate = verify_rollback_idempotent(tool, first_skill, unified)
            gates.append((record["name"], gate["ok"], gate["message"]))

    print("")
    print("=" * 78)
    print("  启停一致性审计（L5，只读）")
    print("=" * 78)
    print(f"  启停状态一致性: {'✅ 一致' if consistent else '❌ 存在漂移'}")
    for d in drift:
        print(f"    ⚠️ 技能 {d['skill']}: {d['states']} → 漂移客户端 {', '.join(d['drift_clients'])}")
    if ineffective:
        print(f"  禁用生效验证: ❌ {len(ineffective)} 项未生效")
        for name, skill in ineffective:
            print(f"    ⚠️ {name}/{skill}: symlink 仍存在，禁用未生效")
    else:
        print("  禁用生效验证: ✅ 全部生效")
    gate_fail = [(n, m) for n, ok, m in gates if not ok]
    if gate_fail:
        print(f"  回滚幂等 gate: ❌ {len(gate_fail)} 个客户端失败")
        for name, msg in gate_fail:
            print(f"    ⚠️ {name}: {msg}")
    elif gates:
        print("  回滚幂等 gate: ✅ 全部通过")
    else:
        print("  回滚幂等 gate: ⏭️ 无 per_skill 形态客户端，无需运行（root 形态仅整体审计）")
    print("")

    # 漂移 / 禁用未生效 / 回滚 gate 失败任一即为不合规（§9）。
    # --strict-skill-state 对审计通道是内建的：一致性已包含在 ok 判定里。
    ok = consistent and not ineffective and not gate_fail
    return 0 if ok else 1


def _run_skill_toggle(args, config, config_path) -> int:
    """Enable/disable one skill across per_skill-form clients (design §6.1)."""
    action = "enable" if args.enable_skill else "disable"
    skill = args.enable_skill or args.disable_skill
    unified = args.unified_dir or config.get("unified_skills_dir", "~/.skills")

    # Gate: skill must exist in the unified repo (exit 2, config error, §9).
    if skill not in repo_skill_names(unified):
        print(f"  ❌ 技能 {skill!r} 不在统一仓库 {unified} 中")
        return 2
    try:
        scan_result = run_scan(config_path=config_path, auto_discover=args.discover)
    except Exception as e:
        print(f"  ❌ 扫描失败: {e}")
        return 2

    dirs_by_client = _stage4_client_skills_dirs(scan_result)
    if getattr(args, "client", None):
        wanted = normalized_name(args.client)
        targets = {k: v for k, v in dirs_by_client.items() if k == wanted}
        if not targets:
            print(f"  ❌ 客户端 {args.client!r} 未找到或未安装")
            return 2
    else:
        targets = dirs_by_client
    if not targets:
        print("  ❌ 没有可操作的已安装客户端")
        return 2

    mcp_registry = config.get("mcp_tools", [])
    toggle_results = []
    exit_code = 0
    for key in sorted(targets):
        dirs = targets[key]
        display_name = key
        for row in scan_result.get("results", []):
            if normalized_name(row.get("tool_name", "")) == key:
                display_name = row.get("tool_name", key)
                break
        registry_entry = find_tool(mcp_registry, display_name)
        tool = {
            "name": display_name,
            "skills_paths": dirs,
            "fix_supported": registry_entry.get("fix_supported", True) if registry_entry else True,
        }
        form = skill_link_form(dirs[0], unified)
        if form != "per_skill":
            if getattr(args, "client", None):
                print(f"  ❌ 客户端 {display_name} 为 {form} 形态，不支持单技能启停（见设计 §14.1）")
                return 2
            print(f"  ⏭️ 跳过 {display_name}: {form} 形态不支持单技能启停")
            continue
        fn = enable_skill if action == "enable" else disable_skill
        res = fn(tool, skill, unified, dry_run=args.dry_run)
        toggle_results.append(res)
        if res["status"] == "error":
            if "rollback failed" in res["message"]:
                print(f"  ❌ {res['name']}: {res['message']}")
                return 2
            exit_code = 1

    marks = {"updated": "✅", "unchanged": "✅", "dry-run": "🔍", "skip": "⏭️", "unsupported": "⏭️", "error": "❌"}
    print("")
    for res in toggle_results:
        print(f"  {marks.get(res['status'], '•')} {action} {skill} @ {res['name']}: {res['status']} - {res['message']}")

    # 复检闭环（design §6.1 step 7）：非 dry-run 时重扫并重跑 check_agents 展示
    # 最新启停状态；退出码由启停自身状态决定（§9），不受 MCP 配置态牵连。
    if not args.dry_run and toggle_results:
        try:
            rescan = run_scan(config_path=config_path, auto_discover=args.discover)
            bundle = load_profile(config, getattr(args, "profile", None), config_path=config_path)
            combined = check_agents(config, rescan, live_probe=args.probe_mcp, profile=bundle["profile"])
            print(format_combined_report(combined))
        except Exception as e:
            print(f"\n  ⚠️ 复检失败: {e}")
    print("")
    return exit_code


def _run_market(args) -> int:
    """`--market` 只读出口。

    全量禁止写操作：安装/升级由 core/skill_market_ops.py 另行处理。
    **不调用 `npx skills check`** —— 该命令名为检查、实为升级。
    """
    from skill_market import check_updates, list_installed, read_sources, search

    want_json = getattr(args, "format", None) == "json"
    try:
        if args.market == "sources":
            payload = read_sources()
        elif args.market == "list":
            payload = list_installed()
        elif args.market == "search":
            if not args.market_query:
                print("  ❌ --market search 需要 --market-query <词>")
                return 2
            payload = search(args.market_query)
        elif args.market == "check":
            payload = check_updates(force=bool(getattr(args, "force", False)))
        else:
            print(f"  ❌ 未知的 --market 子命令: {args.market}")
            return 2
    except Exception as exc:                      # 市场不可用不应中断其他流程
        payload = {"error": str(exc)}

    if want_json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    else:
        _print_market(payload, args.market)
    return 0


def _run_skill_provenance(args) -> int:
    """只读：按来源仓库分组列出已安装技能。

    数据源是 `npx skills` 的 lock（`~/.agents/.skill-lock.json`），只做投影
    不写回。缺失的覆盖度如实报出（unrecorded），绝不把「没记录」当成「没问题」。
    """
    from skill_provenance import provenance_payload
    from skill_market_ops import _skills_dir

    try:
        total = sum(1 for d in _skills_dir().iterdir() if d.is_dir())
    except OSError:
        total = None

    payload = provenance_payload(installed_total=total)

    if getattr(args, "format", None) == "json":
        print(json.dumps(payload, ensure_ascii=False, indent=2))
        return 0

    s = payload["summary"]
    print(f"  已安装来源视图：{s['recorded']} 个技能有来源记录"
          f"（共 {s['sources']} 个来源）")
    if s["installed_total"] is not None:
        print(f"  统一库共 {s['installed_total']} 个技能，"
              f"{s['unrecorded']} 个没有来源记录（手工拷入或整仓库形态）")
    print()
    for g in payload["groups"]:
        print(f"  ── {g['source']}（{g['count']} 个）")
        for item in g["skills"]:
            when = (item.get("installed_at") or "")[:10]
            print(f"      {item['name']}" + (f"   [{when}]" if when else ""))
        print()
    return 0


def _run_market_preview(args) -> int:
    """预览 GitHub 仓库内有哪些技能（只读）。

    为什么不直接装：一个仓库常含多个技能，直接 `add` 会把它们全部装进统一库。
    先 `add -l` 列出来，让用户勾选后再装。

    本出口会**真的执行** `npx skills add <url> -l`（联网读取仓库清单），
    但 `-l` 保证只列不装；解析交给 `parse_preview_skills`。
    """
    from skill_market_ops import _run_npx, parse_preview_skills, plan_repo_preview

    plan = plan_repo_preview(args.market_preview)
    if not plan.get("ok"):
        print(f"  ❌ {plan.get('reason')}")
        return 2

    res = _run_npx(plan["argv"], timeout=180)
    combined = (res.get("stdout") or "") + "\n" + (res.get("stderr") or "")
    parsed = parse_preview_skills(combined)

    payload = {
        "action": "preview",
        "source": plan["source"],
        "argv": plan["argv"],
        "ok": parsed["ok"],
        "skills": parsed["skills"],
        "declared_count": parsed["declared_count"],
        "parsed_count": parsed["parsed_count"],
        "count_mismatch": parsed["count_mismatch"],
        "installed_count": parsed.get("installed_count", 0),
        "new_count": parsed.get("new_count", 0),
        "reason": parsed["reason"] or ("" if res.get("code") == 0 else
                                       (res.get("stderr") or "仓库读取失败")[:300]),
    }

    if getattr(args, "format", None) == "json":
        print(json.dumps(payload, ensure_ascii=False, indent=2))
        return 0 if payload["ok"] else 2

    if not payload["ok"]:
        print(f"  ❌ {payload['reason']}")
        return 2

    print(f"  预览仓库：{payload['source']}")
    installed_n = payload.get("installed_count", 0)
    suffix = f"（已安装 {installed_n}，未安装 {payload['new_count']}）" if installed_n else ""
    print(f"  共 {payload['parsed_count']} 个技能{suffix}：")
    for item in payload["skills"]:
        mark = " [已安装]" if item.get("installed") else ""
        print(f"    - {item['name']}{mark}")
        if item.get("description"):
            desc = item["description"]
            print(f"        {desc[:100]}{'…' if len(desc) > 100 else ''}")
    if payload["count_mismatch"]:
        print(f"  ⚠️ 仓库声明 {payload['declared_count']} 个，只解析出"
              f" {payload['parsed_count']} 个，清单可能不完整")
    print()
    print("  安装示例：--market-install <URL> --market-skills 名字1,名字2 --yes")
    return 0


def _run_market_source_cmds(args) -> int:
    """市场源 CRUD（v0.31.0 #4）：独立早返回出口，读写 data/market_sources.yaml。"""
    from market_sources import list_sources, remove_source, set_source

    as_json = getattr(args, "format", None) == "json"
    try:
        if getattr(args, "list_market_sources", False):
            sources, fallback, invalid = list_sources()
            payload = {"kind": "market-sources", "sources": sources,
                       "fallback": fallback, "invalid": invalid}
            if as_json:
                print(json.dumps(payload, ensure_ascii=False, indent=2))
                return 0
            tag = "（默认回落，未配置）" if fallback else ""
            print(f"  市场源 {len(sources)} 个{tag}:")
            for s in sources:
                state = "启用" if s.get("enabled", True) else "停用"
                url = f" · {s['url']}" if s.get("url") else ""
                print(f"    - {s['id']}（{s['label']} · {s['type']} · {state}{url}）")
            for i in invalid:
                print(f"    ! 无效条目 {i['id']}: {i['reason']}")
            return 0

        spec = getattr(args, "set_market_source", None)
        if spec:
            parts = list(spec)
            sid = parts[0]
            kv = " ".join(parts[1:])
            fields = {}
            for part in kv.split():
                if "=" in part:
                    k, v = part.split("=", 1)
                    fields[k] = v
            label = fields.get("label") or sid
            stype = fields.get("type") or "skills-sh"
            url = fields.get("url") or ""
            enabled = fields.get("enabled", "true").lower() not in ("false", "0", "no")
            result = set_source(sid, label=label, stype=stype, url=url, enabled=enabled)
            if as_json:
                print(json.dumps(result, ensure_ascii=False, indent=2))
                return 0 if result["status"] == "ok" else 2
            print(f"  ✅ {result['message']}")
            if result.get("backup"):
                print(f"  备份: {result['backup']}")
            return 0

        rid = getattr(args, "remove_market_source", None)
        if rid:
            result = remove_source(rid)
            if as_json:
                print(json.dumps(result, ensure_ascii=False, indent=2))
                return 0 if result["status"] in ("ok", "unchanged") else 2
            mark = "✅" if result["status"] == "ok" else "ℹ️"
            print(f"  {mark} {result['message']}")
            if result.get("backup"):
                print(f"  备份: {result['backup']}")
            return 0
    except ValueError as exc:
        print(json.dumps({"error": str(exc)}, ensure_ascii=False) if as_json
              else f"  ❌ {exc}")
        return 2
    return -1  # 未命中任何命令（不应到达）


def _run_set_github_token(args) -> int:
    """--set-github-token <token>：写 data/github_token（空=清除）。

    为什么文件而非环境变量：GUI 从 Finder 启动是 launchd 最小环境，读不到
    shell 的 ~/.zshrc——纯 env 配置对 GUI 无效；文件通道 GUI/CLI 一致。
    环境变量 GITHUB_TOKEN 仍优先（CI/脚本场景）。
    """
    import pathlib as _pl

    # 只读状态（--get-github-token）：脱敏显示，供 GUI 状态行
    if getattr(args, "get_github_token", False):
        import pathlib as _pl2
        import os as _os
        path = _pl2.Path(__file__).resolve().parent / "data" / "github_token"
        env_set = bool(_os.environ.get("GITHUB_TOKEN"))
        file_token = ""
        if path.exists():
            file_token = path.read_text(encoding="utf-8").strip()
        masked = (file_token[:4] + "…" + file_token[-4:]) if len(file_token) > 8 else ("****" if file_token else "")
        payload = {
            "kind": "github-token-status",
            "configured": bool(env_set or file_token),
            "source": "env" if env_set else ("file" if file_token else ""),
            "masked": masked,
        }
        if getattr(args, "format", None) == "json":
            print(json.dumps(payload, ensure_ascii=False, indent=2))
        else:
            state = f"已设置（{payload['source']} 通道，{masked}）" if payload["configured"] else "未设置"
            print(f"  GitHub token: {state}")
        return 0

    token = (getattr(args, "set_github_token", "") or "").strip()
    path = _pl.Path(__file__).resolve().parent / "data" / "github_token"
    if not token:
        if path.exists():
            path.unlink()
            print("  ✅ GitHub token 已清除")
        else:
            print("  ℹ️ 未设置过 token")
        return 0
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(token + "\n", encoding="utf-8")
    masked = token[:4] + "…" + token[-4:] if len(token) > 8 else "****"
    print(f"  ✅ GitHub token 已保存（{masked}，写入 data/github_token）")
    print("  下次「检查更新」即按鉴权配额（5000 次/小时）执行")
    return 0


def _run_market_write(args) -> int:
    """市场写操作出口（安装 / 升级）。

    必须先 --yes：市场技能来自第三方仓库，静默安装是供应链风险。
    """
    from skill_market_ops import (
        classify_install_source,
        execute_plan,
        plan_install,
        plan_install_repo,
        plan_upgrade,
    )

    if args.market_install and args.market_upgrade:
        print("  ❌ --market-install 与 --market-upgrade 互斥")
        return 2

    if args.market_install:
        raw = args.market_install
        cls = classify_install_source(raw)
        if not cls["ok"]:
            print(f"  ❌ {cls['reason']}")
            return 2
        if cls["kind"] == "github":
            # 从 GitHub 仓库安装：必须显式指定技能（或 * 表示全部）。
            # 不接受「不给选择」——那会让一次误点把整仓库技能装进统一库。
            sel = (getattr(args, "market_skills", None) or "").strip()
            names = [s for s in sel.split(",") if s.strip()]
            all_skills = names == ["*"]
            agents = [a for a in
                      (getattr(args, "market_agents", None) or "").split(",")
                      if a.strip()]
            plan = plan_install_repo(
                raw,
                skills=None if all_skills else names,
                all_skills=all_skills,
                agents=agents,
            )
            what = f"从 {cls['owner']}/{cls['repo']} 安装技能"
        else:
            plan = plan_install(raw)
            what = f"安装 {raw}"
    else:
        names = [n for n in str(args.market_upgrade).split(",") if n.strip()]
        plan = plan_upgrade(names)
        what = "升级 " + "、".join(plan.get("names") or names)

    if not plan.get("ok"):
        print(f"  ❌ {plan.get('reason')}")
        return 2

    if not getattr(args, "yes", False):
        print(f"  待执行：{what}")
        print(f"  命令：npx skills {' '.join(plan['argv'])}")
        print("  这是写操作，确认后请加 --yes 重跑。")
        return 2  # 非 0：本次未执行任何写操作

    result = execute_plan(plan)
    # 安装/升级成功后必须让「检查更新」缓存失效（v0.47.2）。
    # 否则用户升级完立刻点「检查更新」，命中的还是升级前的快照 ——
    # 弹框显示「N 可升级」，而实际已经升到最新（用户实测反馈）。
    if result.get("ok"):
        from skill_market import invalidate_check_cache
        invalidate_check_cache()
    want_json = getattr(args, "format", None) == "json"
    if want_json:
        print(json.dumps(result, ensure_ascii=False, indent=2))
    else:
        mark = "完成" if result["ok"] else "失败"
        print(f"  {what} {mark}")
        if result.get("verify"):
            v = result["verify"]
            print(f"  已确认在统一库: {len(v.get('present') or [])} 个"
                  f"，缺失 {len(v.get('missing') or [])} 个")
        if not result["ok"] and result.get("stderr"):
            print(f"  {result['stderr'][:300]}")
    return 0 if result["ok"] else 1


def _run_skill_rollback(args) -> int:
    """技能回滚出口（只读列表 / 写回滚）。

    回滚只认**本工具自己产生的备份**（data/skill_backups/<技能名>/<时间戳>），
    不猜、不去别处找——避免把用户手动放的目录当成备份还原。
    """
    from skill_market_ops import list_skill_backups, restore_skill_backup

    name = args.skill_rollback
    want_json = getattr(args, "format", None) == "json"

    # 只读：列出备份
    if getattr(args, "list_skill_backups", None):
        name = args.list_skill_backups
        backups = list_skill_backups(name)
        if want_json:
            print(json.dumps({"kind": "skill-backups", "name": name,
                              "backups": backups}, ensure_ascii=False, indent=2))
        else:
            if not backups:
                print(f"  {name}：暂无升级前备份")
            else:
                print(f"  {name} 的升级前备份（{len(backups)} 份，新到旧）：")
                for b in backups:
                    print(f"    {b['mtime_text']}  {b['size']} B  {b['path']}")
        return 0

    target = getattr(args, "rollback_to", None)
    if not target:
        backups = list_skill_backups(name)
        if not backups:
            print(f"  ❌ {name} 没有可回滚的备份（升级前未备份或已清理）")
            return 1
        target = backups[0]["path"]
        if not want_json:
            print(f"  使用最近一次备份：{target}")

    if not getattr(args, "yes", False):
        print(f"  待执行：把 {name} 回滚到 {target}")
        print("  这是写操作（会先用当前版本另存一份），确认后请加 --yes 重跑。")
        return 2

    result = restore_skill_backup(name, target)
    if result.get("ok"):
        from skill_market import invalidate_check_cache
        invalidate_check_cache()
    if want_json:
        print(json.dumps({"kind": "skill-rollback", "name": name, **result},
                         ensure_ascii=False, indent=2))
    else:
        if result["ok"]:
            print(f"  {name} 已回滚到备份版本")
            if result.get("previous_saved_at"):
                print(f"  回滚前的版本已另存：{result['previous_saved_at']}")
        else:
            print(f"  ❌ 回滚失败：{result.get('reason')}")
    return 0 if result["ok"] else 1


def _run_skill_backup_maintenance(args) -> int:
    """升级备份的只读统计与写清理（v0.37.6）。

    清理规则见 ``skill_market_ops.prune_skill_backups``：内容去重（同内容只留
    最新一份）+ 每技能保留最近 N 份。用户实测 find-skills 攒了 327 份、其中
    326 份字节完全一致——升级每次都无条件备份，纯粹占盘。
    """
    from skill_market_ops import DEFAULT_BACKUP_KEEP, backup_stats, prune_skill_backups

    want_json = getattr(args, "format", None) == "json"

    if getattr(args, "skill_backup_stats", False):
        stats = backup_stats()
        if want_json:
            print(json.dumps(stats, ensure_ascii=False, indent=2))
        else:
            mb = stats["bytes"] / 1024 / 1024
            print("\n  升级备份：")
            print(f"    技能 {stats['skills']} 个 · 备份 {stats['snapshots']} 份"
                  f" · 占用 {mb:.1f} MB")
            print(f"    可清理 {stats['duplicates']} 份（重复内容或超过每技能 "
                  f"{stats['keep']} 份上限）")
            print(f"    位置：{stats['root']}\n")
        return 0

    dry = bool(getattr(args, "dry_run", False))
    res = prune_skill_backups(keep=DEFAULT_BACKUP_KEEP, dry_run=dry)
    if want_json:
        print(json.dumps(res, ensure_ascii=False, indent=2))
    else:
        icon = {"ok": "  ✅", "dry-run": "  🔍", "nothing-to-prune": "  ⏭️ "}.get(
            res["status"], "  ❌ ")
        print(f"{icon} {res['status']}: {res['message']}")
        if res.get("names"):
            print(f"      涉及技能：{'、'.join(res['names'])}")
    return 0 if res["status"] in ("ok", "dry-run", "nothing-to-prune") else 2


def _run_webdav(args) -> int:
    """WebDAV 远程同步出口（配置 / 状态 / 推 / 拉）。

    同步范围固定为个人配置层（SYNC_FILES）；凭据与技能包本体永不同步。
    推/拉都是覆盖语义，但两端旧值都会各自留档（见 webdav_sync 模块文档）。
    """
    import webdav_sync as wd

    want_json = getattr(args, "format", None) == "json"

    if getattr(args, "set_webdav_url", None) is not None:
        res = wd.set_url(args.set_webdav_url)
        if want_json:
            print(json.dumps(res, ensure_ascii=False, indent=2))
        else:
            if res["ok"]:
                if res.get("cleared"):
                    print("  WebDAV URL 已清除")
                else:
                    print(f"  WebDAV URL 已设置：{res['url']}")
                    if res.get("note"):
                        print(f"  {res['note']}")
            else:
                print(f"  ❌ {res['reason']}")
        return 0 if res["ok"] else 1

    if getattr(args, "set_webdav_credential", None) is not None:
        res = wd.set_credential(args.set_webdav_credential)
        if want_json:
            print(json.dumps(res, ensure_ascii=False, indent=2))
        else:
            if res["ok"]:
                if res.get("cleared"):
                    print("  WebDAV 凭据已清除")
                else:
                    print(f"  WebDAV 凭据已保存（{res.get('masked')}，"
                          f"写入 data/webdav_credential）")
            else:
                print(f"  ❌ {res['reason']}")
        return 0 if res["ok"] else 1

    if getattr(args, "webdav_status", False):
        st = wd.status()
        remote = wd.check_remote() if st["configured"] else {"ok": False, "reason": "配置不完整"}
        payload = dict(st, remote=remote)
        if want_json:
            print(json.dumps(payload, ensure_ascii=False, indent=2))
        else:
            print(f"  WebDAV URL：{st['url'] or '未配置'}")
            print(f"  凭据：{st['credential'] or '未配置'}")
            print(f"  可同步文件：{len(st['files'])} 个"
                  f"（缺 {len(st['missing'])} 个）")
            if st["configured"]:
                if remote.get("ok"):
                    print(f"  远端连通：正常（HTTP {remote.get('http_status')}）")
                else:
                    print(f"  ❌ 远端不可用：{remote.get('reason')}")
        return 0 if not st["configured"] or remote.get("ok") else 1

    action = "push" if getattr(args, "sync_webdav_push", False) else "pull"
    if not getattr(args, "yes", False):
        print(f"  待执行：WebDAV {action}（覆盖语义，两端旧值都会留档）")
        print("  这是跨设备写操作，确认后请加 --yes 重跑。")
        return 2

    res = wd.push() if action == "push" else wd.pull()
    if want_json:
        print(json.dumps(dict(res, action=action), ensure_ascii=False, indent=2))
    else:
        if not res.get("ok") and res.get("reason"):
            print(f"  ❌ {res['reason']}")
        for r in res.get("results") or []:
            mark = {"uploaded": "↑", "downloaded": "↓", "skipped": "·",
                    "failed": "✗"}.get(r["action"], "?")
            line = f"  {mark} {r['file']}: {r['action']}"
            if r.get("bytes"):
                line += f"（{r['bytes']} B）"
            if r.get("reason"):
                line += f"  {r['reason']}"
            print(line)
        print(f"  WebDAV {action} {'完成' if res.get('ok') else '未全部成功'}")
    return 0 if res.get("ok") else 1


def _print_market(payload: dict, kind: str) -> None:
    """人读输出。与 --format json 同源，避免两套口径。"""
    if payload.get("error"):
        print(f"  ❌ {payload['error']}")
        return
    if kind == "sources":
        # v0.31.0：sources 从 dict 改为可配置源列表（market_sources 模型）
        for s in payload.get("sources") or []:
            mark = "可用" if s.get("available") else "不可用"
            state = "启用" if s.get("enabled", True) else "停用"
            line = f"  {s['label']}: {mark} · {state}"
            if s.get("reason"):
                line += f"（{s['reason']}）"
            print(line)
    elif kind == "list":
        rows = payload.get("installed") or []
        print(f"  已装 {len(rows)} 个技能")
        for r in rows:
            print(f"    {r['name']:32} {r.get('source') or '-'}")
    elif kind == "search":
        for r in payload.get("results") or []:
            print(f"    {r['package']:56} {r['installs']}")
        if not payload.get("results"):
            print(f"  {payload.get('reason') or '无结果'}")
    elif kind == "check":
        s = payload.get("summary") or {}
        print(f"  共 {s.get('total', 0)}：有更新 {s.get('outdated', 0)} / "
              f"已最新 {s.get('current', 0)} / 无法检测 {s.get('unknown', 0)}")
        for r in payload.get("updates") or []:
            if r["state"] == "outdated":
                print(f"    {r['name']:32} 远端 {r.get('remote_commit')}")


def _run_skill_usage(args) -> int:
    """`--skill-usage` 只读出口：技能使用统计。

    数据源是各客户端落盘的会话日志（当前仅 Codex 可靠），全程只读、不写盘。
    判据只认工具调用记录（function_call / custom_tool_call）里的技能路径，
    会话注入的技能清单与工具返回内容都不算使用，否则命中数会虚高到全量误报。
    """
    from skill_usage import scan_usage, summarize_text

    want_json = getattr(args, "format", None) == "json"
    try:
        payload = scan_usage(
            since=getattr(args, "usage_since", None),
            progress_path=getattr(args, "progress_file", None),
        )
    except Exception as exc:                      # 日志缺失/损坏不应中断其他流程
        payload = {"error": str(exc)}

    if want_json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    elif payload.get("error"):
        print(f"  ❌ {payload['error']}")
    else:
        print(summarize_text(payload))
    return 0


def _run_merge_advice(args) -> int:
    """`--merge-advice` 只读出口：技能整理建议（FEAT-11）。

    全程只读：判据在 `skill_merge_advisor` 内，本函数不写盘、不移动、不删除。
    `--usage-since` 复用于窗口过滤，因为 `load`/`sessions` 参与保留者打分。
    """
    from skill_merge_advisor import scan_advice, summarize_text

    want_json = getattr(args, "format", None) == "json"
    try:
        payload = scan_advice(since=getattr(args, "usage_since", None))
    except Exception as exc:                      # 库缺失等异常不中断其他流程
        payload = {"error": str(exc)}

    if want_json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    elif payload.get("error"):
        print(f"  ❌ {payload['error']}")
    else:
        print(summarize_text(payload))
    return 0


def _run_skill_insight(args) -> int:
    """`--skill-insight` 只读出口：一次扫描同时产出使用统计与整理建议。

    这两个结论共用同一份会话日志汇总（整理建议的保留者打分依赖 load/sessions，
    零触达判定也来自它），拆成两次调用等于把同一份上千个日志文件的扫描做两遍。
    这里只扫一次 `scan_usage`，把结果注入 `scan_advice`（该参数本就是为此预留的），
    两份结论一起返回，GUI 打开面板即可直接展示，不需要用户等待重算。
    """
    from skill_usage import scan_usage
    from skill_merge_advisor import scan_advice

    want_json = getattr(args, "format", None) == "json"
    since = getattr(args, "usage_since", None)
    payload: Dict[str, Any] = {}
    try:
        usage = scan_usage(
            since=since,
            progress_path=getattr(args, "progress_file", None),
        )
        payload["usage"] = usage
        if usage.get("error"):
            # 会话日志读不了时，整理建议也拿不到触达数据，如实透出而不是给空结论。
            payload["advice"] = {"error": usage["error"]}
        else:
            payload["advice"] = scan_advice(since=since, usage=usage)
    except Exception as exc:                      # 库缺失等异常不中断其他流程
        payload = {"error": str(exc)}

    if want_json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    elif payload.get("error"):
        print(f"  ❌ {payload['error']}")
    else:
        print(summarize_insight_text(payload))
    return 0


def summarize_insight_text(payload: Dict[str, Any]) -> str:
    """文本出口：两段结论拼在一起，保持各自的原有摘要格式。"""
    from skill_usage import summarize_text as usage_text
    from skill_merge_advisor import summarize_text as advice_text

    usage = payload.get("usage") or {}
    advice = payload.get("advice") or {}
    lines = []
    if usage.get("error") or advice.get("error"):
        lines.append(f"  ❌ {usage.get('error') or advice.get('error')}")
        return "\n".join(lines)
    lines.append(usage_text(usage))
    lines.append("")
    lines.append(advice_text(advice).rstrip())
    return "\n".join(lines)


def _run_dsh_plugins(args) -> int:
    """`--dsh-plugins` 只读出口：列出 DSH（DeepSeek Harness）各 profile 的插件。

    为什么值得单列一个页：DSH 的插件真相分散在 `package.json` 的
    `dependencies`（装了什么）、同一文件的 `dsh.profile.bundles`（**启用**了什么）
    与 `cordis.patch.yml`（补丁层）三处。只看 dependencies 会以为「装了=在用」，
    只看 bundles 会漏掉「装了没启用」，两者都会让用户对「现在到底加载了什么」
    判断错误。

    **安全**：patch 层的 config 段里有明文 apiKey（本机实测存在），因此这里只报
    结构统计（条目数 / 禁用数 / 插入数），任何 config 键值与参数一概不输出；
    输出里带 `secrets_redacted: true` 作为显式承诺，由测试守着。
    """
    from dsh_plugins import scan as scan_dsh

    want_json = getattr(args, "format", None) == "json"
    try:
        payload = scan_dsh(getattr(args, "dsh_home", None))
    except Exception as exc:                      # 读不了也要给出可诊断的输出
        payload = {"kind": "dsh-plugins", "error": str(exc),
                   "secrets_redacted": True, "profiles": [],
                   "summary": {"profiles": 0, "plugins": 0, "enabled": 0,
                               "broken": 0, "installed_only": 0}}

    if want_json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
        return 0
    print(format_dsh_plugins_text(payload))
    return 0


def format_dsh_plugins_text(payload: Dict[str, Any]) -> str:
    """文本出口：按 profile 分组，先报汇总再报明细。"""
    if payload.get("error"):
        return f"  ❌ 读取 DSH 插件失败：{payload['error']}"
    summary = payload.get("summary") or {}
    lines = [
        "  DSH 插件清单（只读；patch 层 config 值已脱敏，不显示）",
        f"  来源：{payload.get('profiles_dir', '')}",
        f"  共 {summary.get('profiles', 0)} 个 profile / "
        f"{summary.get('plugins', 0)} 个插件：已启用 {summary.get('enabled', 0)}"
        f"，装了未启用 {summary.get('installed_only', 0)}"
        f"，来源失效 {summary.get('broken', 0)}",
        "",
    ]
    if payload.get("reason"):
        lines.append(f"  {payload['reason']}")
    for prof in payload.get("profiles") or []:
        patch = prof.get("patch") or {}
        lines.append(
            f"  ● {prof['name']}：{prof.get('plugin_count', 0)} 个插件"
            f"（启用 {prof.get('enabled_count', 0)}）"
            f"；patch 条目 {patch.get('entries', 0)}"
            f"，禁用 {patch.get('disables', 0)}"
            f"，插入 {patch.get('inserts', 0)}"
        )
        for plug in prof.get("plugins") or []:
            mark = {"enabled": "启用", "installed": "未启用",
                    "broken": "来源失效"}.get(plug.get("state"), plug.get("state"))
            ver = f" v{plug['version']}" if plug.get("version") else ""
            lines.append(f"      - {plug['name']}{ver}  [{mark}]")
    return "\n".join(lines)


def _run_skill_migrate(args, config, config_path) -> int:
    """Migrate root-form clients to per-skill symlinks (design §14.1 P2).

    Unlocks single-skill enable/disable: root-form clients only support
    whole-repo visibility. Exit codes follow §9: 0 all migrated/unchanged,
    1 a migration failed but rolled back cleanly, 2 config/tool error
    (unknown client, explicit client not migratable, rollback failure).
    """
    unified = args.unified_dir or config.get("unified_skills_dir", "~/.skills")
    try:
        scan_result = run_scan(config_path=config_path, auto_discover=args.discover)
    except Exception as e:
        print(f"  ❌ 扫描失败: {e}")
        return 2

    dirs_by_client = _stage4_client_skills_dirs(scan_result)
    if getattr(args, "client", None):
        wanted = normalized_name(args.client)
        targets = {k: v for k, v in dirs_by_client.items() if k == wanted}
        if not targets:
            print(f"  ❌ 客户端 {args.client!r} 未找到或未安装")
            return 2
    else:
        targets = dirs_by_client
    if not targets:
        print("  ❌ 没有可迁移的已安装客户端")
        return 2

    mcp_registry = config.get("mcp_tools", [])
    migrate_results = []
    exit_code = 0
    for key in sorted(targets):
        dirs = targets[key]
        display_name = key
        for row in scan_result.get("results", []):
            if normalized_name(row.get("tool_name", "")) == key:
                display_name = row.get("tool_name", key)
                break
        registry_entry = find_tool(mcp_registry, display_name)
        tool = {
            "name": display_name,
            "skills_paths": dirs,
            "fix_supported": registry_entry.get("fix_supported", True) if registry_entry else True,
        }
        res = migrate_client_links(tool, unified, dry_run=args.dry_run)
        # 显式 --client 时，不可迁移的结果按配置错误退出（§9）；
        # 缺省全量模式下仅跳过并提示。
        if getattr(args, "client", None) and res["status"] in ("skip", "unsupported", "error"):
            print(f"  ❌ 客户端 {display_name}: {res['status']} - {res['message']}")
            return 2
        migrate_results.append(res)
        if res["status"] == "error":
            if "rollback failed" in res["message"]:
                print(f"  ❌ {res['name']}: {res['message']}")
                return 2
            exit_code = 1

    marks = {"migrated": "✅", "unchanged": "✅", "dry-run": "🔍", "skip": "⏭️", "unsupported": "⏭️", "error": "❌"}
    print("")
    for res in migrate_results:
        print(f"  {marks.get(res['status'], '•')} migrate @ {res['name']}: {res['status']} - {res['message']}")

    # 复检闭环：非 dry-run 时重扫并展示最新形态/启停状态。
    if not args.dry_run and migrate_results:
        try:
            rescan = run_scan(config_path=config_path, auto_discover=args.discover)
            bundle = load_profile(config, getattr(args, "profile", None), config_path=config_path)
            combined = check_agents(config, rescan, live_probe=False, profile=bundle["profile"])
            print(format_combined_report(combined))
        except Exception as e:
            print(f"\n  ⚠️ 复检失败: {e}")
    print("")
    return exit_code


def build_parser() -> argparse.ArgumentParser:
    """Construct the full CLI argument parser (A-7: 从 main() 抽出，拆分 god-function)."""
    parser = argparse.ArgumentParser(
        # 关闭前缀缩写：argparse 默认允许 `--prof` 这类简写，而它会被解析成
        # `--profile` —— 一个被安全边界明令拒绝的重定向参数（Tauri 侧的
        # run_cli 按「裸标志」比对，缩写形式可绕过）。两边一起关掉才成立。
        allow_abbrev=False,
        description="Skill MCP Studio - IDE/Agent Skills 统一化与 Hermes MCP 接入管理工具",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""
示例:
  python3 scan.py                             # 扫描并输出控制台报告
  python3 scan.py --sync                      # 扫描前同步 git 仓库
  python3 scan.py --analyze                   # 包含 Skills 分布分析
  python3 scan.py --clean                     # 包含临时文件清理
  python3 scan.py --report                    # 生成 Markdown 报告文件
  python3 scan.py --fix                       # 自动修复（备份 + 创建 symlink）
  python3 scan.py --fix --dry-run             # 预览模式（不实际修改）
  python3 scan.py --setup-all                  # 设置并检查所有已安装 IDE/Agent
  python3 scan.py --full                      # 完整只读检查 + MCP 探测 + 报告
  python3 scan.py --hermes                    # 检查各工具 Hermes 网关接入状态
  python3 scan.py --unified-dir /path         # 指定统一目录
  python3 scan.py --list-skill-states         # 只读列出各客户端技能启停状态
  python3 scan.py --audit-skill-states        # 只读审计启停一致性（漂移/生效/幂等）
  python3 scan.py --enable-skill tdai --dry-run   # 预览启用某技能
  python3 scan.py --disable-skill tdai --client "Cursor"  # 禁用指定客户端的某技能
  python3 scan.py --migrate-skill-links --dry-run  # 预览 root→逐技能链接迁移
  python3 scan.py --migrate-skill-links --client "WorkBuddy"  # 迁移单个客户端
        """.strip()
    )

    native = parser.add_mutually_exclusive_group()
    native.add_argument('--native-identity', action='store_true',
                        help='只读原生MCP身份能力与验收状态'
                             '（本轮支持范围仅 WorkBuddy 与 DeepSeek Harness；'
                             'OpenCode/Cursor/Claude Code/TRAE/VS Code 等不在范围内）')
    native.add_argument('--native-plan', metavar='HOST',
                        help='只读计划：仅 workbuddy / deepseek-harness 两个宿主，'
                             '其他宿主一律拒绝（DeepSeek 受支持版本见 --native-identity 输出）')
    native.add_argument('--native-apply', metavar='HOST', help='按已审阅plan hash应用原生配置与Skill')
    native.add_argument('--native-rollback', metavar='RECEIPT', help='回滚本模块回执对应变更（拒绝覆盖并发修改）')
    native.add_argument('--native-start', metavar='HOST', help='创建双真实对话验收挑战，不自动启动或重启宿主')
    native.add_argument('--native-capture', metavar='RUN', help='从指定宿主原始工具历史读取验收证据')
    native.add_argument('--native-verify', metavar='RUN', help='回读A/B原生证据并比较真实对话身份')
    native.add_argument('--native-runs', action='store_true', help='列出本模块验收记录')
    native.add_argument('--native-show', metavar='RUN', help='读取验收指令及已采集槽位，继续原验收')
    parser.add_argument('--native-endpoint', metavar='KEY', help='端点库中的key，不接受配置文件重定向')
    parser.add_argument('--native-if-match', metavar='HASH', help='计划中的原配置指纹')
    parser.add_argument('--native-repository-key', metavar='KEY', help='验收时用于远端解析的规范仓库身份')
    parser.add_argument('--native-slot', choices=['A', 'B'], help='双真实对话验收槽位')
    parser.add_argument('--native-session', metavar='ID', help='来自当前宿主的真实对话ID（非路径）')

    parser.add_argument(
        "--report", action="store_true",
        help="生成 Markdown 报告文件（scan-report.md）"
    )
    parser.add_argument(
        "--fix", action="store_true",
        help="自动修复（备份原目录 + 创建 symlink）"
    )
    parser.add_argument(
        "--dry-run", action="store_true",
        help="预览模式：显示将要执行的操作，但不实际修改"
    )
    parser.add_argument(
        "--unified-dir", type=str, default=None,
        help="指定统一的 skills 仓库路径（覆盖配置文件）"
    )
    parser.add_argument(
        "--discover", action="store_true",
        help="启用自动发现新工具（覆盖配置文件）"
    )
    parser.add_argument(
        "--config", type=str, default=None,
        help="指定配置文件路径"
    )
    # === 新增参数 ===
    parser.add_argument(
        "--sync", action="store_true",
        help="同步：扫描前执行 git pull 同步"
    )
    parser.add_argument(
        "--analyze", action="store_true",
        help="分析：扫描完成后进行 Skills 分布分析并给出整理建议"
    )
    parser.add_argument(
        "--clean", action="store_true",
        help="清理：交互式提交未提交文件 + 清理临时文件，确保工作区干净"
    )
    parser.add_argument(
        "--full", action="store_true",
        help="完整只读模式：Skills + MCP + 端点探测 + 报告"
    )
    parser.add_argument(
        "--hermes", action="store_true",
        help="[已废弃] 旧 Hermes 通道检查，已并入 --mcp 统一检查的 legacy_channels 输出",
    )
    parser.add_argument(
        "--ai-memory", action="store_true",
        help="[已废弃] 旧 ai-memory 通道检查，已并入 --mcp 统一检查",
    )
    parser.add_argument(
        "--fix-ai-memory", action="store_true",
        help="[已废弃] 请改用 --fix-mcp 统一修复（本 flag 仅作为别名转发）",
    )
    parser.add_argument(
        "--no-interactive", action="store_true",
        help="非交互模式：跳过所有用户确认，自动处理所有变更"
    )
    parser.add_argument(
        "--push", action="store_true",
        help="推送：清理完成后自动 git push 到远程仓库"
    )
    parser.add_argument(
        "--update", action="store_true",
        help="版本检查：检查每个 skill 是否有远程更新，列出当前版本和最新版本"
    )
    parser.add_argument(
        "--scan-only", action="store_true",
        help="仅执行基础扫描 + 路径验证 + 变更追踪（不执行其他操作）"
    )
    parser.add_argument("--skills", action="store_true", help="检查 IDE/Agent Skills 统一状态")
    parser.add_argument("--mcp", action="store_true", help="检查单一 Hermes MCP 配置")
    parser.add_argument("--probe-mcp", action="store_true", help="执行 MCP initialize 和 tools/list")
    parser.add_argument(
        "--endpoint-status", action="store_true",
        help="单独检查端点连通性（真探活；与配置审计无关，不影响审计退出码）",
    )
    parser.add_argument("--fix-skills", action="store_true", help="修复 Skills 路径（兼容 --fix）")
    parser.add_argument("--fix-mcp", action="store_true", help="写入统一 Hermes MCP 配置（带备份）")
    parser.add_argument(
        "--setup-all", action="store_true",
        help="一键设置并检查所有已安装 IDE/Agent 的 Skills 和统一 MCP",
    )
    parser.add_argument(
        "--remove-legacy-mcp",
        action="store_true",
        help="直接备份并移除旧 Hermes/legacy MCP 条目（纯删除，配合 --client 定向清理单个客户端）",
    )
    parser.add_argument(
        "--snapshot", action="store_true",
        help="产出持久化快照 data/last_snapshot.yaml 并与上次对比（4 维度变更检测，只读不探活）",
    )
    parser.add_argument(
        "--ignore-change", type=str, default=None, metavar="DIM:NAME:TYPE",
        help="把一条变更加入忽略清单（幂等）；配合 --snapshot 后按提示的维度/名称/类型填写",
    )
    parser.add_argument(
        "--unignore-change", type=str, default=None, metavar="DIM:NAME:TYPE",
        help="从忽略清单移除一条变更",
    )
    parser.add_argument(
        "--list-ignored", action="store_true",
        help="列出当前忽略清单（支持 --format json）",
    )
    parser.add_argument(
        "--prune-ignored", action="store_true",
        help="清除忽略清单里「当前快照已不再报告」的条目（显式执行，避免误清）",
    )
    parser.add_argument(
        "--set-setting", type=str, default=None, metavar="KEY=VALUE",
        help="设置 config.yaml 的 settings 段键值（如 patrol_enabled=true / patrol_interval_minutes=30），带备份",
    )
    parser.add_argument(
        "--get-setting", type=str, default=None, metavar="KEY",
        help="读取 config.yaml 的 settings 段键值后退出",
    )
    parser.add_argument(
        "--set-active-profile", type=str, default=None, metavar="KEY",
        help="设置活动 endpoint profile（空字符串清除），写入 overlay 带备份",
    )
    parser.add_argument(
        "--set-auto-discover", type=str, default=None, metavar="KEY=VALUE",
        help="设置 auto_discover 段字段（目前仅 enabled=true|false），写入 overlay 带备份",
    )
    parser.add_argument(
        "--export-config", type=str, default=None, metavar="PATH|icloud",
        help="导出配置为单 JSON（生效视图 + 端点库 auth_token 脱敏 + 自动发现清单）；"
             "icloud 别名解析为 iCloud Drive 固定路径（仅 macOS）",
    )
    parser.add_argument(
        "--skip-discovered", action="store_true",
        help="配合 --export-config：省略 discovered_tools 段（目标机自行重新发现）",
    )
    parser.add_argument(
        "--import-config", type=str, default=None, metavar="PATH|icloud",
        help="合并导入配置导出包（导入值优先、不删除本地键；按正典通道分流写 "
             "overlay / trunk / discovered，导入前自动备份）",
    )
    # iCloud 完整备份（2026-11-16）：与 --export-config 分工见 core/cloud_backup.py
    # —— 导出脱敏用于换机分享，备份含密钥用于灾难恢复。
    parser.add_argument(
        "--icloud-backup", action="store_true",
        help="把配置与数据（config.yaml + data/ 下的 overlay/discovered/sources/token）"
             "备份到 iCloud Drive（仅保留最新一份，自动清理旧份；仅 macOS；内容加密）",
    )
    parser.add_argument(
        "--list-icloud-backups", action="store_true",
        help="列出 iCloud 上的备份（新的在前）",
    )
    parser.add_argument(
        "--restore-icloud-backup", type=str, default=None, metavar="ID|PATH",
        help="按备份恢复配置与数据（写前对每个文件生成 .bak-<ts>）",
    )
    parser.add_argument(
        "--prune-icloud-backups", action="store_true",
        help="删除超出保留份数的旧备份（配合 --keep，默认 1）",
    )
    parser.add_argument(
        "--icloud-backup-status", action="store_true",
        help="只读汇总：备份目录、份数、总字节、最近一份时间",
    )
    parser.add_argument(
        "--keep", type=int, default=7, metavar="N",
        help="配合 --prune-icloud-backups：保留最近 N 份（默认 1）",
    )
    parser.add_argument(
        "--profile", type=str, default=None,
        help="指定 endpoint profile（覆盖 config.yaml 的 active_profile）",
    )
    parser.add_argument(
        "--list-profiles", action="store_true",
        help="列出 config.yaml 中可用的 endpoint profiles 后退出",
    )
    parser.add_argument(
        "--all-profiles", action="store_true",
        help="遍历全部 profile，输出跨 profile 汇总报告（与 --profile 互斥）",
    )
    parser.add_argument(
        "--format", type=str, default=None,
        choices=["table", "csv", "json", "md"],
        help="机读报告格式：table（默认，人类报告）/ csv / json / md；"
             "配合 --all-profiles 输出跨 profile 汇总，单独使用输出单 profile 快照",
    )
    # === 阶段四：按需加载与启停（L5） ===
    parser.add_argument(
        "--enable-skill", type=str, default=None, metavar="SKILL",
        help="启用指定技能（缺省作用于全部 per_skill 形态客户端；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--disable-skill", type=str, default=None, metavar="SKILL",
        help="禁用指定技能（缺省作用于全部 per_skill 形态客户端；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--client", type=str, default=None, metavar="CLIENT",
        help="限定启停/迁移/列表/修复/清理作用于指定客户端（配合 --enable-skill/--disable-skill/--migrate-skill-links/--list-skill-states/--fix-skills/--fix-mcp/--remove-legacy-mcp）",
    )
    parser.add_argument(
        "--audit-skill-states", action="store_true",
        help="只读审计跨客户端启停一致性（漂移 + 禁用生效 + 回滚幂等）",
    )
    parser.add_argument(
        "--list-skill-states", action="store_true",
        help="只读列出各客户端技能启停状态矩阵",
    )
    parser.add_argument(
        "--strict-skill-state", action="store_true",
        help="把启停一致性纳入 result_ok（与 --audit-skill-states 或 --full 同用）",
    )
    parser.add_argument(
        "--migrate-skill-links", action="store_true",
        help="把 root 形态客户端迁移为逐技能 symlink（解锁单技能启停；写操作，支持 --dry-run/--client）",
    )
    # === 阶段五（通用管理台）：端点库 CRUD 与挂载调整、客户端发现/清单 ===
    parser.add_argument(
        "--list-endpoints", action="store_true",
        help="列出端点库（endpoint key / name / url / transport）后退出",
    )
    parser.add_argument(
        "--add-endpoint", type=str, default=None, metavar="KEY",
        help="新增/覆盖端点库条目（配合 --endpoint-name/--endpoint-url/--endpoint-required-yaml）",
    )
    parser.add_argument(
        "--remove-endpoint", type=str, default=None, metavar="KEY",
        help="从端点库删除条目（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--update-endpoint", type=str, default=None, metavar="KEY",
        help="更新端点 url/name（配合 --set-url/--set-name）",
    )
    parser.add_argument(
        "--endpoint-name", type=str, default=None,
        help="配合 --add-endpoint：端点的 MCP server name（正典名）",
    )
    parser.add_argument(
        "--endpoint-url", type=str, default=None,
        help="配合 --add-endpoint：端点的 URL（streamable-http 必填；stdio 可留空）",
    )
    parser.add_argument(
        "--endpoint-transport", type=str, default=None, choices=["streamable-http", "stdio"],
        help="配合 --add-endpoint：传输类型（默认 streamable-http）",
    )
    parser.add_argument(
        "--endpoint-command", type=str, default=None,
        help="配合 --add-endpoint / --test-endpoint：stdio 本地命令（如 npx -y @modelcontextprotocol/server-filesystem）",
    )
    parser.add_argument(
        "--set-command", type=str, default=None,
        help="配合 --update-endpoint：替换 stdio 本地命令",
    )
    parser.add_argument(
        "--endpoint-required-yaml", type=str, default=None,
        help="配合 --add-endpoint：JSON 字符串形式的能力组映射 {group: [tool...]}",
    )
    parser.add_argument(
        "--set-url", type=str, default=None,
        help="配合 --update-endpoint：替换 url",
    )
    parser.add_argument(
        "--set-name", type=str, default=None,
        help="配合 --update-endpoint：替换 server name",
    )
    parser.add_argument(
        "--endpoint-auth-token", type=str, default=None,
        help="配合 --add-endpoint / --update-endpoint / --test-endpoint：认证 Token（Bearer，明文存进端点库）",
    )
    parser.add_argument(
        "--endpoint-auth-mode", type=str, default=None, choices=["token", "env", "keychain", "file"],
        help="配合 --add-endpoint / --update-endpoint / --test-endpoint：凭据来源。"
             "token=明文现行为（默认）；env=环境变量；keychain=系统钥匙串；file=本机凭据文件。"
             "引用型模式只写引用进客户端配置，明文不落盘。",
    )
    parser.add_argument(
        "--endpoint-auth-env", type=str, default=None, metavar="VAR",
        help="配合 --endpoint-auth-mode env：读取 token 的环境变量名（默认 HERMES_MCP_AUTH_TOKEN）",
    )
    parser.add_argument(
        "--endpoint-auth-keychain", type=str, default=None, metavar="SERVICE",
        help="配合 --endpoint-auth-mode keychain：钥匙串条目的服务名（如 hermes-unified-mcp）",
    )
    parser.add_argument(
        "--endpoint-auth-keychain-account", type=str, default=None, metavar="ACCOUNT",
        help="配合 --endpoint-auth-keychain：钥匙串条目账户名（默认当前用户名）",
    )
    parser.add_argument(
        "--endpoint-auth-file", type=str, default=None, metavar="PATH",
        help="配合 --endpoint-auth-mode file：存放 token 的文件路径（建议 0600）",
    )
    parser.add_argument(
        "--auth-secret-status", type=str, default=None, metavar="KEY",
        help="只读：报告端点凭据来源与是否取得到（脱敏，绝不回显明文）。KEY=all 报告全部端点",
    )
    parser.add_argument(
        "--check-credential", action="store_true",
        help="配合 --auth-secret-status：真正读取一次凭据（钥匙串会弹系统授权），"
             "用于确认「存了且取得出来」；默认只检查存在性",
    )
    parser.add_argument(
        "--set-auth-secret", type=str, default=None, metavar="KEY",
        help="写操作：把凭据存进声明的来源。配合 --endpoint-auth-mode keychain 写系统钥匙串，"
             "file 写凭据文件；值从配对的 --endpoint-auth-token 读取（空=删除）",
    )
    parser.add_argument(
        "--test-endpoint", type=str, default=None, metavar="KEY",
        help="探测指定端点：MCP initialize + tools/list（支持 --endpoint-auth-token）",
    )
    parser.add_argument(
        "--attach-endpoints", type=str, default=None, metavar="KEY[,KEY...]",
        help="设置客户端 mcp_attach（配合 --client；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--remove-mcp-entry", type=str, default=None, metavar="KEY[,KEY...]",
        help="移除指定 MCP 条目（配合 --client；高风险条目需 --force-high-risk；支持 --dry-run）",
    )
    parser.add_argument(
        "--remove-mcp-class", type=str, default=None,
        choices=["attached", "legacy", "unmanaged"],
        help="按分类批量清理 MCP 条目（配合 --client；默认跳过高风险，需 --include-high-risk）",
    )
    parser.add_argument(
        "--force-high-risk", action="store_true",
        help="配合 --remove-mcp-entry：允许删除疑似客户端自带的条目",
    )
    parser.add_argument(
        "--include-high-risk", action="store_true",
        help="配合 --remove-mcp-class：批量清理时纳入疑似客户端自带的条目",
    )
    parser.add_argument(
        "--list-config-backups", action="store_true",
        help="只读列出该客户端配置的历史备份（配合 --client）",
    )
    parser.add_argument(
        "--restore-config-backup", type=str, default=None, metavar="PATH",
        help="从备份还原该客户端配置（配合 --client；整文件覆盖；支持 --dry-run）",
    )
    # === 约束文件（AGENTS.md / CLAUDE.md 等，v0.37.7）===
    parser.add_argument(
        "--list-rules", action="store_true",
        help="只读：列出各客户端的主要约束文件（AGENTS.md / CLAUDE.md / GEMINI.md …）状态",
    )
    parser.add_argument(
        "--read-rules", type=str, default=None, metavar="CLIENT",
        help="只读：读取某客户端约束文件内容（目录则列文件清单；配合 --rules-index）",
    )
    parser.add_argument(
        "--write-rules", type=str, default=None, metavar="CLIENT",
        help="写回某客户端约束文件（先备份再原子写；内容来自 --rules-file）",
    )
    parser.add_argument(
        "--rules-file", type=str, default=None, metavar="PATH",
        help="配合 --write-rules：要写入的内容所在文件",
    )
    parser.add_argument(
        "--rules-content", type=str, default=None, metavar="TEXT",
        help="配合 --write-rules：直接传入内容（GUI 用；与 --rules-file 二选一）",
    )
    parser.add_argument(
        "--rules-index", type=int, default=0, metavar="N",
        help="配合 --read-rules / --write-rules：第几个约束路径（默认 0）",
    )
    parser.add_argument(
        "--list-mcp-inventory", action="store_true",
        help="只读列出各客户端当前配置的全部 MCP 条目及分类（attached/legacy/unmanaged）",
    )
    parser.add_argument(
        "--management", action="store_true",
        help="输出三栏管理台管理快照 JSON（IDE/Skills/MCP 三面板；配合 --format json）",
    )
    parser.add_argument(
        "--only", type=str, default=None, metavar="BLOCKS",
        help="配合 --management：只构建指定块（逗号分隔：endpoints/mcp/agents/skills/"
             "mainstream/settings），用于「操作后只刷新该操作影响的内容」，"
             "不重跑整份审计；其中 endpoints 为纯配置读取，可完全跳过技能扫描",
    )
    parser.add_argument(
        "--version", action="store_true",
        help="只读输出应用版本信息 JSON（X.Y.Z + build 数字格式，供「关于」页）",
    )
    parser.add_argument(
        "--add-client", type=str, default=None, metavar="NAME",
        help="手动添加客户端到 discovered 持久化（配合 --client-skills-path/--client-type；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--client-skills-path", type=str, default=None,
        help="配合 --add-client：客户端的 skills 目录路径",
    )
    parser.add_argument(
        "--client-type", type=str, default=None,
        help="配合 --add-client：客户端类型（默认 AI Coding Assistant）",
    )
    parser.add_argument(
        "--client-config-path", type=str, default=None,
        help="配合 --add-client：客户端 MCP 配置文件路径（如 ~/.foo/mcp.json）",
    )
    parser.add_argument(
        "--client-mcp-format", type=str, default=None,
        help="配合 --add-client：MCP 配置格式（json/toml/jsonc，默认 json）",
    )
    parser.add_argument(
        "--client-mcp-key-path", type=str, default=None,
        help="配合 --add-client：MCP servers 键路径（如 mcpServers，默认 mcpServers）",
    )
    parser.add_argument(
        "--client-mcp-attach", type=str, default=None,
        help="配合 --add-client：逗号分隔的挂载端点 key（如 hermes-home,generic-http）",
    )
    parser.add_argument(
        "--client-app-bundle", type=str, default=None,
        help="配合 --add-client：安装检测用的 App Bundle 路径（如 /Applications/Foo.app）",
    )
    parser.add_argument(
        "--market", type=str, default=None,
        choices=["sources", "list", "search", "check"],
        help="技能市场（只读）：sources=源可用性 list=已装清单 "
             "search=搜索（需 --market-query）check=检查更新（版本比对，v0.31.0）",
    )
    parser.add_argument(
        "--list-market-sources", action="store_true",
        help="列出市场源清单（v0.31.0：可配置源，默认回落 skills.sh）",
    )
    parser.add_argument(
        "--set-market-source", nargs="+", default=None, metavar=("ID", "KEY=VALUE"),
        help="新增/更新市场源（v0.31.0，upsert）：--set-market-source <id> label=<名> "
             "type=<skills-sh|github-repo> [url=<仓库>] [enabled=<true|false>]",
    )
    parser.add_argument(
        "--remove-market-source", type=str, default=None, metavar="ID",
        help="删除市场源（v0.31.0；默认源 skills.sh 也可删）",
    )
    parser.add_argument(
        "--set-github-token", type=str, default=None, metavar="TOKEN",
        help="设置 GitHub API token（v0.31.0：写 data/github_token，GUI/CLI 一致生效；"
             "空字符串=清除）。提升更新检查配额 60→5000 次/小时",
    )
    parser.add_argument(
        "--get-github-token", action="store_true",
        help="读取 GitHub token 状态（v0.31.0：脱敏显示，只读）",
    )
    parser.add_argument(
        "--force", action="store_true",
        help="配合 --market check：跳过缓存强制刷新（v0.31.0）",
    )
    parser.add_argument(
        "--market-query", type=str, default=None,
        help="配合 --market search：搜索词",
    )
    parser.add_argument(
        "--market-install", type=str, default=None, metavar="PKG_OR_URL",
        help="从技能市场安装（写操作，需 --yes）：包名 owner/repo@skill，"
             "或 GitHub 地址 https://github.com/owner/repo",
    )
    parser.add_argument(
        "--market-skills", type=str, default=None, metavar="NAMES",
        help="配合 --market-install 的 GitHub 地址：指定要装的技能名，"
             "逗号分隔；用 * 表示全部",
    )
    parser.add_argument(
        "--market-agents", type=str, default=None, metavar="AGENTS",
        help="配合 --market-install：指定要启用的客户端，逗号分隔",
    )
    parser.add_argument(
        "--market-preview", type=str, default=None, metavar="URL",
        help="预览 GitHub 仓库里有哪些技能（只读，npx skills add -l）",
    )
    parser.add_argument(
        "--skill-provenance", action="store_true",
        help="只读：按来源仓库分组列出已安装技能（读 npx skills 的 lock）",
    )
    parser.add_argument(
        "--market-upgrade", type=str, default=None, metavar="NAME",
        help="升级已装技能（写操作，需 --yes）：可按逗号分隔多个技能名",
    )
    parser.add_argument(
        "--yes", action="store_true",
        help="配合 --market-install/--market-upgrade/--skill-rollback：确认执行写操作",
    )
    # === 技能回滚（v0.31.0 #4 后半）===
    parser.add_argument(
        "--list-skill-backups", type=str, default=None, metavar="NAME",
        help="列出某技能的升级前备份（只读）",
    )
    parser.add_argument(
        "--skill-rollback", type=str, default=None, metavar="NAME",
        help="把技能回滚到最近一次升级前的备份（写操作，需 --yes）",
    )
    parser.add_argument(
        "--rollback-to", type=str, default=None, metavar="PATH",
        help="配合 --skill-rollback：指定备份路径（默认取最近一次）",
    )
    parser.add_argument(
        "--prune-skill-backups", action="store_true",
        help="清理升级前备份：内容去重 + 每技能保留最近 N 份（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--skill-backup-stats", action="store_true",
        help="只读：升级备份总量（技能数 / 份数 / 占用 / 可清理的重复份数）",
    )
    # === WebDAV 远程同步（v0.31.1，#3 后半）===
    parser.add_argument(
        "--set-webdav-url", type=str, default=None, metavar="URL",
        help="设置 WebDAV 远端根 URL（写 data/webdav_config.yaml，空串=清除）",
    )
    parser.add_argument(
        "--set-webdav-credential", type=str, default=None, metavar="USER:PASS",
        help="设置 WebDAV 凭据（写 data/webdav_credential，0600；空串=清除）",
    )
    parser.add_argument(
        "--webdav-status", action="store_true",
        help="查看 WebDAV 同步状态（只读，凭据脱敏）",
    )
    parser.add_argument(
        "--sync-webdav-push", action="store_true",
        help="本地个人配置推送到远端（写操作，需 --yes；上传前备份远端旧值）",
    )
    parser.add_argument(
        "--sync-webdav-pull", action="store_true",
        help="从远端拉取个人配置到本地（写操作，需 --yes；覆盖前备份本地旧值）",
    )
    # === 技能使用统计（FEAT-10，只读、零侵入）===
    parser.add_argument(
        "--skill-usage", action="store_true",
        help="统计各技能的真实使用情况（读 Codex 会话日志）：加载/浏览/编辑 + 最近使用时间",
    )
    parser.add_argument(
        "--usage-since", type=str, default=None, metavar="ISO_DATE",
        help="配合 --skill-usage：只统计该日期之后的动作（如 2026-08-24）",
    )
    parser.add_argument(
        "--skill-insight", action="store_true",
        help="一次扫描同时产出使用统计与整理建议（两者共用会话日志汇总，避免重扫）",
    )
    parser.add_argument(
        "--dsh-plugins", action="store_true",
        help="列出 DSH（DeepSeek Harness）各 profile 的插件与启用状态（只读；patch 层 config 值不输出）",
    )
    parser.add_argument(
        "--dsh-home", type=str, default=None, metavar="PATH",
        help="配合 --dsh-plugins：指定 DSH 配置根目录（默认 ~/.dsh）",
    )
    parser.add_argument(
        "--progress-file", type=str, default=None, metavar="PATH",
        help="配合 --skill-usage/--merge-advice：把扫描进度原子写入该文件（GUI 轮询用，只写进度不写结论）",
    )
    # === 技能整理建议（FEAT-11，只读，不删不改不移）===
    parser.add_argument(
        "--merge-advice", action="store_true",
        help="产出技能整理建议（只读）：可执行合并组 / 上游仅标注 / 已否决变体，不删改任何文件",
    )
    parser.add_argument(
        "--client-command", type=str, default=None,
        help="配合 --add-client：安装检测用的 CLI 命令（如 foo）",
    )
    parser.add_argument(
        "--client-config-paths", type=str, default=None,
        help="配合 --add-client：安装检测用的配置文件路径，逗号分隔（如 ~/.foo/mcp.json,~/.foo/settings.json）",
    )
    parser.add_argument(
        "--update-client", type=str, default=None, metavar="NAME",
        help="更新已注册客户端的安装证据/目录设置（配合 --app-bundles/--commands/--config-paths/--skills-path/--mcp-config-path/--scan-dir；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--app-bundles", type=str, default=None,
        help="配合 --update-client：安装检测用 App Bundle 路径，逗号分隔",
    )
    parser.add_argument(
        "--commands", type=str, default=None,
        help="配合 --update-client：安装检测用 CLI 命令，逗号分隔",
    )
    parser.add_argument(
        "--config-paths", type=str, default=None,
        help="配合 --update-client：安装检测用配置文件路径，逗号分隔",
    )
    parser.add_argument(
        "--skills-path", type=str, default=None,
        help="配合 --update-client：客户端 skills 目录路径",
    )
    parser.add_argument(
        "--mcp-config-path", type=str, default=None,
        help="配合 --update-client：客户端 MCP 配置文件路径",
    )
    parser.add_argument(
        "--scan-dir", type=str, default=None,
        help="配合 --update-client：客户端默认扫描目录",
    )
    parser.add_argument(
        "--add-defaults", action="store_true",
        help="一键「默认添加」所有主流 IDE/Agent 到 discovered 持久化（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--remove-client", type=str, default=None, metavar="NAME",
        help="移除客户端：本机停用 + discovered 条目 + 残留配置 + skills 链接（不删 trunk 共享注册表；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--cleanup-config", action="store_true",
        help="清理 config_only（仅有配置、无 app/cli）客户端的残留配置文件（配合 --client 定向清理单个客户端；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--set-unified-dir", type=str, default=None, metavar="PATH",
        help="写入 config.yaml 的 unified_skills_dir（写操作，支持 --dry-run）",
    )
    # === 阶段五（通用管理台）：skill 级文件操作（备份 / 导出 / 重命名 / 软删除） ===
    parser.add_argument(
        "--backup-skill", type=str, default=None, metavar="SKILL",
        help="备份指定 skill 目录到统一目录 _backup/（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--export-skill", type=str, default=None, metavar="SKILL",
        help="导出指定 skill 目录为 zip（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--rename-skill", type=str, default=None, metavar="SKILL",
        help="编辑指定 skill 的 SKILL.md 显示名/描述（配合 --new-name/--new-description；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--new-name", type=str, default=None, metavar="NAME",
        help="配合 --rename-skill：新显示名",
    )
    parser.add_argument(
        "--new-description", type=str, default=None, metavar="DESC",
        help="配合 --rename-skill：新描述",
    )
    parser.add_argument(
        "--delete-skill", type=str, default=None, metavar="SKILL",
        help="软删除指定 skill：先备份再移入统一目录 _trash/（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--set-tool-path", nargs=3, metavar=("TOOL", "FIELD", "VALUE"),
        help="覆盖某个内置 Agent 的默认路径（写 data/local_overrides.yaml）；"
             "FIELD 可取 app_bundles / commands / config_paths / skills_path / "
             "mcp_config_path / rules_paths",
    )
    parser.add_argument(
        "--reset-tool-path", nargs="+", metavar="TOOL",
        help="清除路径覆盖：`--reset-tool-path TOOL FIELD` 只清该字段，"
             "`--reset-tool-path TOOL` 清整个工具",
    )
    parser.add_argument(
        "--shared-rules-audit", action="store_true",
        help="只读检查：每个 Agent 的约束文件里是否都有当前共享约束块，"
             "以及内容是否与配置一致（不写任何文件）",
    )
    parser.add_argument(
        "--shared-rules-get", action="store_true",
        help="读取当前共享约束内容（配合 --format json）",
    )
    parser.add_argument(
        "--shared-rules-set", type=str, default=None, metavar="TEXT",
        help="保存共享约束内容（空串 = 清空，等于停用）",
    )
    parser.add_argument(
        "--shared-rules-toggle", nargs=2, metavar=("CLIENT", "on|off"),
        help="开 / 关某个 Agent 的共享约束参与开关（关掉的 Agent 不参与检查与同步）",
    )
    parser.add_argument(
        "--shared-rules-apply", nargs="*", default=None, metavar="CLIENT",
        help="把共享约束块同步进指定客户端（不指定 = 所有已配置的客户端）；"
             "只替换/插入标记块，块外内容逐字节不动；写前自动备份",
    )
    parser.add_argument(
        "--list-tool-paths", action="store_true",
        help="列出当前的路径覆盖（内置注册表之上叠加的那层）",
    )
    parser.add_argument(
        "--prune-skill-lock", action="store_true",
        help="清理来源登记表里「统一库已无目录」的残留登记（写操作，支持 --dry-run；"
             "只删磁盘上确实不存在的条目，改前自动备份登记表）",
    )
    parser.add_argument(
        "--merge-skills", action="store_true",
        help="按整理建议执行合并（FEAT-12，写操作）：把 --merge-fold 的技能备份后"
             "移入 _trash/，保留 --merge-keep 不动；执行前会重算判据确认建议仍成立",
    )
    parser.add_argument(
        "--merge-keep", type=str, default=None, metavar="SKILL",
        help="配合 --merge-skills：保留的技能（不被改动）",
    )
    parser.add_argument(
        "--merge-fold", type=str, default=None, metavar="A,B",
        help="配合 --merge-skills：要归并的技能，逗号分隔；传 all 表示全部可执行组",
    )

    # === Git 技能源（2026-11-07）：把「一个 Git 目录」作为技能来源登记与同步 ===
    parser.add_argument(
        "--list-git-sources", action="store_true",
        help="只读：列出已登记的 Git 技能源及其状态（分支 / 提交 / 领先落后 / 技能数）",
    )
    parser.add_argument(
        "--add-git-source", type=str, default=None, metavar="PATH",
        help="把已存在的 Git 目录登记为技能源（不 clone；配合 --git-source-id/--git-source-label）",
    )
    parser.add_argument(
        "--adopt-git-source", action="store_true",
        help="自动把当前统一技能目录登记为主源（只在从未登记过任何 Git 源时生效；"
             "统一目录不是 git 工作区则如实拒绝；支持 --dry-run）",
    )
    parser.add_argument(
        "--remove-git-source", type=str, default=None, metavar="ID",
        help="从登记表移除 Git 源（只移除登记，磁盘目录保留）",
    )
    parser.add_argument(
        "--git-source-id", type=str, default=None, metavar="ID",
        help="配合 --add-git-source：自定义源 id（默认取目录名）",
    )
    parser.add_argument(
        "--git-source-label", type=str, default=None, metavar="LABEL",
        help="配合 --add-git-source：展示用名称",
    )
    parser.add_argument(
        "--clone-git-source", type=str, default=None, metavar="URL",
        help="从远端 clone 一个技能源到 --git-source-target（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--git-source-target", type=str, default=None, metavar="PATH",
        help="配合 --clone-git-source：clone 目标目录",
    )
    parser.add_argument(
        "--git-branch", type=str, default=None, metavar="BRANCH",
        help="配合 --clone-git-source：指定分支",
    )
    parser.add_argument(
        "--set-primary-git-source", type=str, default=None, metavar="ID",
        help="把某 Git 源设为统一技能目录（同一时刻只有一个；等价于 --set-unified-dir 的新入口）",
    )
    parser.add_argument(
        "--check-git-sources", action="store_true",
        help="只读：fetch 后报告各 Git 源的领先/落后情况（不改变工作区）",
    )
    parser.add_argument(
        "--pull-git-sources", action="store_true",
        help="拉取各 Git 源（默认仅快进；分叉或脏工作区拒绝；支持 --dry-run）",
    )
    parser.add_argument(
        "--commit-git-sources", action="store_true",
        help="把各 Git 源的本地改动提交为一个 commit（先看清单再确认；支持 --dry-run）",
    )
    parser.add_argument(
        "--git-commit-message", type=str, default=None, metavar="MSG",
        help="配合 --commit-git-sources：提交信息（默认自动生成）",
    )
    parser.add_argument(
        "--push-git-sources", action="store_true",
        help="推送各 Git 源的本地提交到远端（支持 --dry-run）",
    )
    parser.add_argument(
        "--git-merge", action="store_true",
        help="配合 --pull-git-sources：允许合并（默认仅 fast-forward，分叉即拒绝）",
    )
    parser.add_argument(
        "--git-discover", type=str, default=None, metavar="PATH",
        help="只读：递归发现某个目录下的技能（顶层计入数量，嵌套单独列出）",
    )

    return parser


def _snapshot_totals(snap) -> dict:
    """从完整快照里取 3 个维度的「当前数量」，供弹框展示系统规模。

    与 diff 的 summary（变更数）互补：无变更时 diff 必然全是 0，
    全 0 的界面看不出任何信息，所以另给一组当前状态数量。
    口径与 GUI 概览卡片保持一致，避免两处数字对不上。
    """
    agents = list(snap.get("agents") or [])
    skills = snap.get("skills") or {}
    mcp = snap.get("mcp") or {}
    # MCP：已发现客户端的条目总数（inventory 展开后的条目数）
    mcp_entries = 0
    for c in mcp.get("clients") or []:
        if isinstance(c, dict):
            mcp_entries += len(c.get("inventory") or [])
    # DSH 插件（v0.39.8）：托盘面板第四格此前显示 Hook——Hook 功能已于 v0.33.0 整体
    # 下线，那一格永远读不到数、恒为 0。改成 DSH 插件数（与「DSH 插件」页同源）。
    # 只在 DSH 目录存在时扫描；扫描异常静默降级为 0，绝不因为一个可选的只读统计
    # 让整个托盘面板失败。
    dsh_plugins = 0
    try:
        from dsh_plugins import scan as _scan_dsh
        # 必须传 None 让 dsh_plugins 自己解析默认根目录：传 "~/.dsh" 字面量会让它以
        # **未展开的路径**去找 profiles，结果 0 个 profile、0 个插件（实测踩过）。
        # 与 `--dsh-plugins` 的默认参数（args.dsh_home = None）保持同一入口。
        dsh_plugins = int(((_scan_dsh(None) or {}).get("summary") or {}).get("plugins") or 0)
    except Exception:  # noqa: BLE001 - 可选统计，失败不影响主的快照
        dsh_plugins = 0
    return {
        "agents": len(agents),
        "mcp": mcp_entries,
        "skills": len(skills.get("skills") or []),
        "dsh": dsh_plugins,
    }


def _run_set_setting(args, config_path) -> int:
    """写入 config.yaml 的 settings 段单个键（文本级改写，保留注释）。

    独立早返回出口（2026-10-12 修正）。**为什么必须早返回**：此前它排在 11 阶段
    主流程的末尾，于是「写一个设置」会顺带把整个审计跑完，并**继承审计的退出码**
    —— 实测本机有 6 个技能目录缺失，`--set-setting patrol_enabled=true` 明明打印了
    「✅ patrol_enabled = True」，进程却以 **1** 退出。GUI 据此判「保存失败」，还把
    1600 字符的技能扫描报告当成错误详情写在页面上（用户截图反馈）。
    写入是否成功只应由写入本身决定，与无关的审计结论无关 —— 与 ``--get-setting`` /
    ``--snapshot`` 的早返回是同一类修正。

    退出码：0=写入成功；2=参数或写入失败（与修复类写操作的既有约定一致）。
    """
    print("")
    print("=" * 60)
    print("  Set setting")
    print("=" * 60)
    try:
        from file_atomic import atomic_write, backup_path
        _parts = args.set_setting.split("=", 1)
        if len(_parts) != 2:
            raise ValueError(f"格式错误，需 KEY=VALUE，得到: {args.set_setting}")
        _key, _val = _parts[0].strip(), _parts[1].strip()
        _allowed = {"patrol_enabled", "patrol_interval_minutes"}
        if _key not in _allowed:
            raise ValueError(f"不支持的设置键: {_key}（允许: {', '.join(sorted(_allowed))}）")
        if _key == "patrol_enabled":
            _val_norm = _val.lower() in ("true", "1", "yes", "on")
        elif _key == "patrol_interval_minutes":
            _val_norm = max(5, int(_val))
        else:
            _val_norm = _val
        # 读取磁盘原文并做**文本级**改写。为什么不用 yaml.safe_dump：那会把整份配置
        # 重新序列化 —— 内联数组被拆成多行、全部注释被抹掉（实测改一个布尔值产生
        # 数百行 diff 且丢失 50 行注释）。另外刻意重读磁盘而不是用内存里的 config：
        # core/scanner.run_scan 会原地 apply_profile_sources 把个人端点与凭据并进该
        # 对象，整体回写会把真实 auth_token 落进主干 config.yaml（曾被密钥自检拦下）。
        with open(config_path, "r", encoding="utf-8") as _fh:
            _raw = _fh.read()
        _new_raw = _set_setting_in_text(_raw, _key, _val_norm)
        _bak = backup_path(config_path)
        atomic_write(config_path, _new_raw, 0o644)
        print(f"  ✅ {_key} = {_val_norm}")
        if _bak:
            print(f"  备份: {_bak}")
        return 0
    except Exception as e:
        print(f"\n  ❌ Set setting failed: {e}")
        return 2


def _run_get_setting(args, config) -> int:
    """读取 config.yaml 的 settings 段单个键。

    独立早返回出口：支持 --format json，且 Rust 侧的巡检开关判定与菜单勾选态
    都按结构化字段取值；若落到通用快照路由会被截走（同 --snapshot 的坑）。

    JSON 形态固定为 `{"key": ..., "value": ..., "set": true/false}`，
    其中 value 保留原始类型（布尔就是布尔，不是字符串），调用方无需再解析文本。
    """
    _as_json = getattr(args, "format", None) == "json"
    _key = args.get_setting
    _settings = config.get("settings") or {}
    _set = _key in _settings
    _val = _settings.get(_key)

    if _as_json:
        print(json.dumps(
            {"key": _key, "value": _val, "set": _set},
            ensure_ascii=False,
            indent=2,
        ))
        return 0

    print("")
    print("=" * 60)
    print("  Get setting")
    print("=" * 60)
    if not _set:
        print(f"  ⚠️ {_key} 未设置")
    else:
        print(f"  {_key} = {_val}")
    return 0


def _run_set_active_profile(args, config, config_path) -> int:
    """设置活动 endpoint profile，写入**真正生效**的那层覆盖文件。

    实现下沉到 ``config_store.set_active_profile``（2026-11-04 实测缺陷）：
    此前本函数自己挑写入目标，挑的是优先级**最低**的覆盖层，于是
    「命令打印 ✅ 成功、load_config 读回旧值」。判定与清理同在一处，
    CLI 与测试共用同一个实现。
    """
    from config_store import set_active_profile

    key = (args.set_active_profile or "").strip()
    print("")
    print("=" * 60)
    print("  Set active profile")
    print("=" * 60)
    result = set_active_profile(config_path, key)
    if result["status"] != "ok":
        print(f"  ❌ {result['message']}")
        return 2
    shown = key if key else "(已清除)"
    print(f"  ✅ active_profile = {shown}")
    print(f"     写入: {result['path']}")
    for other in result.get("cleared") or []:
        print(f"     已清除低优先级层的同名键: {other}")
    return 0


def _run_set_auto_discover(args, config, config_path) -> int:
    """设置 auto_discover 段字段，写入 overlay（带备份）。

    目前仅支持 enabled=true|false。auto_discover 是顶层键（不在 settings 下），
    但走 overlay 同一路径。
    """
    import os as _os
    import yaml as _yaml
    from config_store import _overlay_target, _atomic_write

    print("")
    print("=" * 60)
    print("  Set auto-discover")
    print("=" * 60)
    try:
        spec = args.set_auto_discover
        parts = spec.split("=", 1)
        if len(parts) != 2:
            raise ValueError(f"格式错误，需 KEY=VALUE，得到: {spec}")
        _key, _val = parts[0].strip(), parts[1].strip()
        if _key != "enabled":
            raise ValueError(f"不支持的 auto_discover 字段: {_key}（目前仅支持 enabled）")
        _val_norm = _val.lower() in ("true", "1", "yes", "on")

        target = _overlay_target(config_path)
        existing = {}
        if _os.path.isfile(target):
            with open(target, "r", encoding="utf-8") as fh:
                existing = _yaml.safe_load(fh) or {}
        ad = existing.get("auto_discover") or {}
        if not isinstance(ad, dict):
            ad = {}
        ad["enabled"] = _val_norm
        existing["auto_discover"] = ad
        rendered = _yaml.safe_dump(existing, allow_unicode=True, default_flow_style=False)
        _atomic_write(target, rendered, 0o644)
        print(f"  ✅ auto_discover.{_key} = {_val_norm}")
        return 0
    except Exception as e:
        print(f"\n  ❌ Set auto-discover failed: {e}")
        return 2


def _run_export_config(args, config_path) -> int:
    """--export-config <path|icloud>：导出配置为单 JSON（v0.30.0 #3）。

    独立早返回出口（与 --set-setting 同模式）：导出是否成功只由导出本身
    决定，不跑后续审计。退出码 0=成功；2=路径/写入失败（icloud 别名在非
    macOS 上报错也走这里）。
    """
    print("")
    print("=" * 60)
    print("  Export config")
    print("=" * 60)
    try:
        from config_porter import export_config

        result = export_config(
            args.export_config,
            config_path=config_path,
            include_discovered=not getattr(args, "skip_discovered", False),
            dry_run=bool(getattr(args, "dry_run", False)),
        )
        if result["status"] == "dry-run":
            print(f"  {result['message']}")
            # 设计 §3.4：dry-run 打印将写的 JSON（脱敏后）——用户能预览导出包
            # 全文（含脱敏后的 profiles），确认无误再实写。
            print(json.dumps(result.get("payload") or {}, ensure_ascii=False, indent=2))
            return 0
        print(f"  ✅ {result['message']}")
        if result.get("backup"):
            print(f"  备份（覆盖旧导出）: {result['backup']}")
        return 0
    except Exception as e:
        print(f"\n  ❌ Export config failed: {e}")
        return 2


def _run_import_config(args, config_path) -> int:
    """--import-config <path|icloud>：合并导入配置导出包（v0.30.0 #3）。

    独立早返回出口。导入值优先、不删除本地键；按正典通道分流（overlay /
    text-rewrite trunk / discovered），导入前自动备份。退出码 0=成功（含
    「无变更」）；2=包校验或写入失败。
    """
    print("")
    print("=" * 60)
    print("  Import config")
    print("=" * 60)
    try:
        from config_porter import import_config

        result = import_config(
            args.import_config,
            config_path=config_path,
            dry_run=bool(getattr(args, "dry_run", False)),
        )
        print(f"  {'✅' if result['status'] == 'ok' else 'ℹ️'} {result['message']}")
        for label, bak in (result.get("backups") or {}).items():
            if bak:
                print(f"  备份（{label}）: {bak}")
        return 0
    except Exception as e:
        print(f"\n  ❌ Import config failed: {e}")
        return 2


def _run_icloud_backup_cmds(args) -> int:
    """iCloud 完整备份的创建 / 列出 / 恢复 / 清理（2026-11-16，macOS 专属）。

    独立早返回出口。与 --export-config 的分工：导出**脱敏**、用于换机与分享；
    备份**含密钥**、用于灾难恢复（见 core/cloud_backup.py 模块 docstring）。

    退出码：0=成功（含 dry-run 与「无备份」这类正常空态）；2=平台不支持、
    文件缺失、包校验或写入失败。
    """
    from cloud_backup import (
        backup_status,
        create_backup,
        list_backups,
        prune_backups,
        restore_backup,
    )

    as_json = getattr(args, "format", None) == "json"
    dry = bool(getattr(args, "dry_run", False))

    def _emit(payload: dict, human: str) -> None:
        if as_json:
            print(json.dumps(payload, ensure_ascii=False, indent=2))
        else:
            print(f"  {human}")

    try:
        if getattr(args, "icloud_backup_status", False):
            payload = backup_status()
            if as_json:
                print(json.dumps(payload, ensure_ascii=False, indent=2))
                return 0
            if not payload["available"]:
                print(f"  ℹ️ {payload['reason']}")
                return 0
            latest = payload.get("latest")
            print(f"  iCloud 备份目录: {payload['root']}")
            print(f"  备份份数: {payload['count']} · 合计 {payload['bytes']} 字节")
            if latest:
                print(f"  最近一份: {latest['id']}（{latest['mtime_text']}）")
            else:
                print("  最近一份: 暂无")
            return 0

        if getattr(args, "list_icloud_backups", False):
            items = list_backups()
            payload = {"kind": "icloud-backups", "backups": items}
            if as_json:
                print(json.dumps(payload, ensure_ascii=False, indent=2))
                return 0
            if not items:
                print("  （iCloud 上还没有备份）")
                return 0
            print(f"  共 {len(items)} 份备份:")
            for item in items:
                print(f"    - {item['id']} · {item['mtime_text']} · {item['size']} 字节")
            return 0

        if getattr(args, "restore_icloud_backup", None):
            result = restore_backup(args.restore_icloud_backup, dry_run=dry)
            _emit(result, f"{'✅' if result['status'] == 'ok' else 'ℹ️'} {result['message']}")
            return 0

        if getattr(args, "prune_icloud_backups", False):
            result = prune_backups(keep=int(getattr(args, "keep", 7)), dry_run=dry)
            _emit(result, f"{'✅' if result['status'] == 'ok' else 'ℹ️'} {result['message']}")
            return 0

        # 默认动作：创建一份备份
        result = create_backup(dry_run=dry)
        _emit(result, f"{'✅' if result['status'] == 'ok' else 'ℹ️'} {result['message']}")
        return 0
    except Exception as e:
        if as_json:
            print(json.dumps({"status": "error", "message": str(e)},
                             ensure_ascii=False, indent=2))
        else:
            print(f"\n  ❌ iCloud backup failed: {e}")
        return 2


def _parse_fingerprint(raw: str):
    """解析 ``DIM:NAME:TYPE`` 形式的变更指纹。

    名称本身可能含冒号（罕见但可能），故只按前两个冒号切分，其余归 TYPE。
    """
    parts = raw.split(":", 2)
    if len(parts) != 3 or not all(p.strip() for p in parts):
        raise ValueError(
            f"格式错误，需 DIM:NAME:TYPE，得到: {raw}（例：mcp:Cursor:mcp_entry_changed）"
        )
    return parts[0].strip(), parts[1].strip(), parts[2].strip()


def _run_ignored(args) -> int:
    """忽略清单的列出 / 增删出口（只读列出 + 幂等增删）。

    独立早返回出口：``--list-ignored`` 支持 ``--format json``，
    若落到通用快照路由会被截走（同 ``--snapshot`` / ``--get-setting`` 的坑）。
    """
    from ignored_changes import (
        DEFAULT_IGNORED_PATH,
        add_ignored,
        load_ignored,
        remove_ignored,
    )

    _as_json = getattr(args, "format", None) == "json"

    if getattr(args, "ignore_change", None):
        try:
            dim, name, ctype = _parse_fingerprint(args.ignore_change)
        except ValueError as exc:
            print(f"  ❌ {exc}")
            return 2
        items = add_ignored(dim, name, ctype)
        if _as_json:
            print(json.dumps(
                {"action": "ignore", "added": {"dim": dim, "name": name, "type": ctype},
                 "count": len(items)},
                ensure_ascii=False, indent=2,
            ))
        else:
            print(f"  ✅ 已忽略: {dim} / {name} / {ctype}")
            print(f"  清单现有 {len(items)} 条（{DEFAULT_IGNORED_PATH}）")
        return 0

    if getattr(args, "unignore_change", None):
        try:
            dim, name, ctype = _parse_fingerprint(args.unignore_change)
        except ValueError as exc:
            print(f"  ❌ {exc}")
            return 2
        items = remove_ignored(dim, name, ctype)
        if _as_json:
            print(json.dumps(
                {"action": "unignore", "removed": {"dim": dim, "name": name, "type": ctype},
                 "count": len(items)},
                ensure_ascii=False, indent=2,
            ))
        else:
            print(f"  ✅ 已取消忽略: {dim} / {name} / {ctype}")
            print(f"  清单现有 {len(items)} 条")
        return 0

    # 列出
    items = load_ignored()
    if _as_json:
        print(json.dumps({"count": len(items), "ignored": items}, ensure_ascii=False, indent=2))
        return 0

    print("")
    print("=" * 60)
    print("  Ignored changes")
    print("=" * 60)
    if not items:
        print("  （空）")
    else:
        for it in items:
            print(f"  • {it.get('dim')} / {it.get('name')} / {it.get('type')}")
        print(f"  共 {len(items)} 条")
    return 0


def _run_snapshot_diff(args, config, config_path) -> int:
    """4 维度变更检测：与上次快照对比并保存新基线。

    必须是独立早返回出口：本命令支持 --format json，且 GUI 直接解析整个
    stdout；若落到通用快照路由（_run_single_profile_snapshot）会被截走，
    GUI 拿到的就是完整快照而不是 diff。处理方式同 --market / --skill-insight。
    带 --format json 时**只**输出 diff 的 JSON，便于机读。
    """
    _as_json = getattr(args, "format", None) == "json"
    if not _as_json:
        print("")
        print("=" * 60)
        print("  Snapshot diff (4-dimension change detection)")
        print("=" * 60)
    try:
        from snapshot_diff import load_last_snapshot, compare_snapshots, save_last_snapshot
        from management_snapshot import build_management_snapshot
        _snap = build_management_snapshot(config, config_path, live_probe=False, only=args.only)
        _old = load_last_snapshot()
        _diff = compare_snapshots(_old, _snap)
        save_last_snapshot(_snap)
        # 应用忽略清单：被用户「保持」的变更不再计入，避免每轮巡检重复打扰。
        #
        # 刻意**不**在这里自动 prune。prune 的语义是「变更消失即清理」，但
        # 「消失」有两种成因：变更真的被修复了，或基线刚刚被本轮 save_last_snapshot
        # 推进过。在同一轮里无法区分二者——实测后果是用户刚「保持」的变更
        # 下一轮就被清掉，忽略形同失效。清理改为显式命令（--prune-ignored），
        # 由用户确认变更确实不再出现时执行。
        from ignored_changes import filter_changes, load_ignored
        _raw_diff = _diff  # 保留未过滤版本，供 prune 判断「变更是否还在」
        _diff = filter_changes(_diff, load_ignored())
        # --prune-ignored：清理「当前快照已不再报告」的条目。
        # 必须用**未过滤**的 _raw_diff：过滤后的集合里恰好不含被忽略的变更，
        # 拿它去 prune 会把用户刚「保持」的条目全部误清。
        if getattr(args, "prune_ignored", False):
            from ignored_changes import prune_ignored
            _before = len(load_ignored())
            _after = prune_ignored(_raw_diff)
            if not _as_json:
                print(f"  🧹 清理忽略清单: {_before} → {len(_after)} 条")
        # 附带当前状态数量：无变更时 diff 的 summary 全为 0，
        # 弹框若只显示变更数就没有任何信息量。
        _diff["totals"] = _snapshot_totals(_snap)
        if _as_json:
            print(json.dumps(_diff, ensure_ascii=False, indent=2))
            return 0
        if _diff.get("is_first"):
            print("  ℹ️ 首次快照，已保存基线（data/last_snapshot.yaml）")
        elif not _diff.get("has_changes"):
            print("  ✅ 无变更")
        else:
            _summary = _diff.get("summary", {})
            print(f"  检测到变更：agents={_summary.get('agents', 0)} mcp={_summary.get('mcp', 0)} skills={_summary.get('skills', 0)}")
            for _dim_name, _dim_changes in (_diff.get("dimensions") or {}).items():
                if not _dim_changes:
                    continue
                print(f"\n  [{_dim_name}]")
                for _c in _dim_changes:
                    print(f"    • {_c.get('name', '?')}: {_c.get('detail', '')}")
        return 0
    except Exception as e:
        if _as_json:
            print(json.dumps({"error": str(e)}, ensure_ascii=False, indent=2))
        else:
            print(f"\n  ❌ Snapshot diff failed: {e}")
        return 1


def main() -> int:
    args = resolve_modes(build_parser().parse_args())

    # 阶段二 §7.2/ADR-10：工具自身运行错误（各 Phase 内部异常）→ 退出码 2，
    # 与判定性 0/1 分层；这里收集，收尾统一映射，避免"恒为 0 残留"。
    internal_errors: List[str] = []
    # 修复类写操作（--fix-skills / --fix-mcp）失败同样映射退出码 2：修复项自身
    # error 不算"审计结论（0/1）"，而属"工具执行失败"，须让调用方（GUI 按退出
    # 码判成功与否）能识别——否则失败也恒为 0，前端会误报"修复成功"。
    repair_errors: List[str] = []

    # D-2: 旧参数仅作别名/废弃。--hermes 与旧通道别名不再运行旧多通道检查器
    # （其语义已并入 --mcp 统一检查的 legacy_channels 字段）；
    # --fix 旧别名转发到 --fix-mcp。显式废弃告警，避免"失效门面"静默误导调用方。
    if args.hermes or args.ai_memory:
        print("  ⚠️ --hermes/旧通道别名 已废弃，改用 --mcp（统一检查已含旧通道）。")
    args.fix = args.fix or args.fix_skills
    args.fix_mcp = args.fix_mcp or args.fix_ai_memory
    args.hermes = False
    args.ai_memory = False
    # --scan-only: 仅保留 always-on 阶段（Phase 1, 3, 4, 状态保存）
    if args.scan_only:
        args.sync = False
        args.analyze = False
        args.fix = False
        args.clean = False
        args.push = False
        args.report = False
        args.hermes = False
        args.ai_memory = False
        args.update = False
        args.skills = True
        args.mcp = False
        args.probe_mcp = False

    # --push 需要配合 --clean 使用
    if args.push and not args.clean:
        print("  ⚠️ --push 需要配合 --clean 使用，单独使用 --push 无效果")

    # 加载配置
    try:
        config = load_config(args.config)
    except Exception as e:
        print(f"  ❌ 配置加载失败: {e}")
        return 2
    unified_dir = args.unified_dir or config.get("unified_skills_dir", "~/.skills")
    config_path = args.config or os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "config.yaml"
    )

    if any(getattr(args, 'native_' + name, None) for name in
           ('identity', 'plan', 'apply', 'rollback', 'start', 'capture', 'verify', 'runs', 'show')):
        return _run_native_identity(args, config, config_path)

    # 阶段一 endpoint profile 抽象：解析 --profile / active_profile，选择目标端点。
    if args.list_profiles:
        print("\n  可用 endpoint profiles:")
        for name in list_profiles(config):
            print(f"    - {name}")
        print("")
        return 0

    # 阶段五（通用管理台）：端点库 CRUD / 挂载 / MCP 清单（早返回，先于阶段一二三四）。
    # Git 技能源（2026-11-07）：一组早返回出口，先于其它阶段（它们不需要扫描）。
    _git_src_flags = (
        "list_git_sources", "add_git_source", "remove_git_source",
        "clone_git_source", "check_git_sources", "pull_git_sources",
        "push_git_sources", "git_discover", "set_primary_git_source",
        "commit_git_sources", "adopt_git_source",
    )
    if any(getattr(args, name, None) for name in _git_src_flags):
        return _run_git_source_commands(args, config, config_path)

    if getattr(args, "list_endpoints", False):
        return _run_list_endpoints(args, config, config_path)
    if getattr(args, "add_endpoint", None):
        return _run_add_endpoint(args, config, config_path)
    if getattr(args, "remove_endpoint", None):
        return _run_remove_endpoint(args, config, config_path)
    if getattr(args, "update_endpoint", None):
        return _run_update_endpoint(args, config, config_path)
    if getattr(args, "test_endpoint", None):
        return _run_test_endpoint(args, config, config_path)
    # 凭据来源（2026-11-04）：读取/写入门控与端点 CRUD 同组早返回。
    if getattr(args, "auth_secret_status", None):
        return _run_auth_secret_status(args, config, config_path)
    if getattr(args, "set_auth_secret", None):
        return _run_set_auth_secret(args, config, config_path)
    if getattr(args, "attach_endpoints", None):
        return _run_attach_endpoints(args, config, config_path)
    if (getattr(args, "list_rules", False)
            or getattr(args, "read_rules", None)
            or getattr(args, "write_rules", None)):
        return _run_rules(args)
    if (getattr(args, "shared_rules_audit", False)
            or getattr(args, "shared_rules_get", False)
            or getattr(args, "shared_rules_set", None) is not None
            or getattr(args, "shared_rules_apply", None) is not None
            or getattr(args, "shared_rules_toggle", None)):
        return _run_shared_rules(args)
    if (getattr(args, "set_tool_path", None)
            or getattr(args, "reset_tool_path", None)
            or getattr(args, "list_tool_paths", False)):
        return _run_tool_path_commands(args)
    if getattr(args, "list_mcp_inventory", False):
        return _run_list_mcp_inventory(args, config, config_path)
    # 阶段五增量：MCP 条目删除 / 清理 / 配置备份还原。与上面几条管理台命令同属
    # 「早返回」组，必须排在阶段三的通用 `--format json` 快照路由
    # （_run_single_profile_snapshot）之前：这四个命令也支持 --format json，
    # 且需要只输出自身结果的干净 stdout（GUI 直接 JSON.parse 整个 stdout），
    # 否则通用快照路由会先截走 --format json 的调用。
    if getattr(args, "remove_mcp_entry", None):
        return _run_remove_mcp_entry(args, config, config_path)
    if getattr(args, "remove_mcp_class", None):
        return _run_remove_mcp_class(args, config, config_path)
    if getattr(args, "list_config_backups", False):
        return _run_list_config_backups(args, config, config_path)
    if getattr(args, "restore_config_backup", None):
        return _run_restore_config_backup(args, config, config_path)
    if getattr(args, "management", False):
        return _run_management(args, config, config_path)
    # 端点连通性独立出口：与审计并列而非包含在内。放在这里（早于通用快照路由）
    # 以确保它拿到自己的 JSON/文本输出，不被后续「全量快照」分支截走。
    if getattr(args, "endpoint_status", False):
        return _run_endpoint_status(args, config, config_path)
    if getattr(args, "version", False):
        return _run_version(args, config, config_path)
    if getattr(args, "add_client", None):
        return _run_add_client(args, config, config_path)
    if getattr(args, "update_client", None):
        return _run_update_client(args, config, config_path)
    if getattr(args, "add_defaults", False):
        return _run_add_defaults(args, config, config_path)
    if getattr(args, "remove_client", None):
        return _run_remove_client(args, config, config_path)
    if getattr(args, "cleanup_config", False):
        return _run_cleanup_config(args, config, config_path)
    if getattr(args, "set_unified_dir", None):
        return _run_set_unified_dir(args, config, config_path)
    if getattr(args, "backup_skill", None):
        return _run_skill_backup(args, config, config_path)
    if getattr(args, "export_skill", None):
        return _run_skill_export(args, config, config_path)
    if getattr(args, "rename_skill", None):
        return _run_skill_rename(args, config, config_path)
    if getattr(args, "delete_skill", None):
        return _run_skill_delete(args, config, config_path)
    if getattr(args, "prune_skill_lock", False):
        return _run_prune_skill_lock(args)
    if getattr(args, "merge_skills", False):
        return _run_merge_skills(args, config, config_path)

    # 技能市场（FEAT-9）同属这一组：它带 --format json，且 GUI 直接
    # JSON.parse 整个 stdout，若排在通用快照路由之后会被截走。
    # 只读；安装/升级不在 CLI 出口内。
    if getattr(args, "market", None):
        return _run_market(args)
    if getattr(args, "skill_provenance", False):
        return _run_skill_provenance(args)
    if getattr(args, "market_preview", None):
        return _run_market_preview(args)
    if getattr(args, "market_install", None) or getattr(args, "market_upgrade", None):
        return _run_market_write(args)

    # 技能回滚（v0.31.0 #4 后半）：只读列表与写回滚共用出口，必须排在
    # 通用快照路由之前（否则 --format json 会被快照截走）。
    if getattr(args, "skill_rollback", None) or getattr(args, "list_skill_backups", None):
        return _run_skill_rollback(args)

    # 备份维护（v0.37.6）：只读统计与写清理，与回滚同组。
    if (getattr(args, "prune_skill_backups", False)
            or getattr(args, "skill_backup_stats", False)):
        return _run_skill_backup_maintenance(args)

    # WebDAV 远程同步（v0.31.1）：配置/状态/推/拉共用出口。
    if (getattr(args, "set_webdav_url", None) is not None
            or getattr(args, "set_webdav_credential", None) is not None
            or getattr(args, "webdav_status", False)
            or getattr(args, "sync_webdav_push", False)
            or getattr(args, "sync_webdav_pull", False)):
        return _run_webdav(args)

    # 技能使用统计（FEAT-10）同上：只读，且带 --format json 供 GUI 直接
    # JSON.parse，必须排在通用快照路由之前。
    if getattr(args, "skill_insight", False):
        return _run_skill_insight(args)

    # DSH 插件清单（v0.31.4）：独立只读出口，必须排在通用快照路由之前，
    # 否则 --format json 会被快照出口截走，GUI 拿到的是整份审计而不是插件清单。
    if getattr(args, "dsh_plugins", False):
        return _run_dsh_plugins(args)

    if getattr(args, "skill_usage", False):
        return _run_skill_usage(args)

    # 技能整理建议（FEAT-11）同上：只读且 GUI 会 JSON.parse 整段 stdout，
    # 必须排在通用快照路由之前，否则输出会被快照截走。
    if getattr(args, "merge_advice", False):
        return _run_merge_advice(args)

    # 阶段二：--all-profiles 一次遍历全部 profile，输出跨 profile 汇总报告。
    if getattr(args, "all_profiles", False):
        return _run_all_profiles(args, config, config_path)

    # 阶段三：单 profile 机读快照（--format json/csv/md 且非 --all-profiles）。
    # 「一键合并预览」需要结构化数据（扫描清单 + 变更报告 + 修复计划），
    # 在通用快照之前优先走固定 JSON 出口，供 GUI 渲染成表格 + 分页。
    if args.fix_skills and getattr(args, "format", None) == "json":
        return _run_fix_skills_preview(args, config, config_path)

    # 忽略清单增删查（E 阶段）：--list-ignored 支持 --format json，
    # 必须排在通用快照路由之前，否则输出会被快照截走。
    if (
        getattr(args, "list_ignored", False)
        or getattr(args, "ignore_change", None)
        or getattr(args, "unignore_change", None)
    ):
        return _run_ignored(args)

    # 读取单个 setting（D 阶段）：只读 + 支持 --format json，Rust 侧巡检与
    # 菜单勾选态都按结构化字段取值，必须排在通用快照路由之前。
    if getattr(args, "get_setting", None):
        return _run_get_setting(args, config)

    # 写入单个 setting（2026-10-12）：与 --get-setting 同为独立出口 —— 写操作
    # 早返回后退出码只反映写入本身，不再被后续审计结论污染（见 _run_set_setting）。
    if getattr(args, "set_setting", None):
        return _run_set_setting(args, config_path)

    # 设置活动 endpoint profile / 自动发现开关（PRD §10 #1）：独立写命令，
    # 走 overlay 路径（与 --set-setting 同一模式），早返回不跑审计。
    if getattr(args, "set_active_profile", None) is not None:
        return _run_set_active_profile(args, config, config_path)
    if getattr(args, "set_auto_discover", None):
        return _run_set_auto_discover(args, config, config_path)

    # 配置导入/导出（v0.30.0 #3）：独立早返回出口——导出/导入是否成功只由
    # 该操作本身决定；导入是写操作，早返回后不跑后续无关审计阶段。
    if getattr(args, "export_config", None):
        return _run_export_config(args, config_path)
    if getattr(args, "import_config", None):
        return _run_import_config(args, config_path)

    # iCloud 完整备份（2026-11-16）：独立早返回出口——备份/恢复是否成功只由
    # 该操作本身决定，不跑后续审计。非 macOS 在模块内显式报错。
    if (getattr(args, "icloud_backup", False)
            or getattr(args, "list_icloud_backups", False)
            or getattr(args, "restore_icloud_backup", None)
            or getattr(args, "prune_icloud_backups", False)
            or getattr(args, "icloud_backup_status", False)):
        return _run_icloud_backup_cmds(args)

    # 市场源 CRUD（v0.31.0 #4）：独立早返回出口（写 data/market_sources.yaml，
    # 不跑审计）。
    if (getattr(args, "list_market_sources", False)
            or getattr(args, "set_market_source", None)
            or getattr(args, "remove_market_source", None)):
        return _run_market_source_cmds(args)

    # GitHub token（v0.31.0）：独立早返回出口（读状态/写 data/github_token）。
    if getattr(args, "set_github_token", None) is not None or getattr(args, "get_github_token", False):
        return _run_set_github_token(args)

    # 变更检测（B 阶段）：只读 + 支持 --format json，GUI 解析整个 stdout，
    # 必须排在通用快照路由之前，否则输出会被快照截走。
    if getattr(args, "snapshot", False):
        return _run_snapshot_diff(args, config, config_path)

    if getattr(args, "format", None) in ("json", "csv", "md"):
        return _run_single_profile_snapshot(args, config, config_path)

    # 阶段四：按需加载与启停（L5）入口，先于 11 阶段主流程早返回。
    if args.migrate_skill_links and (args.enable_skill or args.disable_skill):
        print("  ❌ --migrate-skill-links 与 --enable-skill/--disable-skill 互斥")
        return 2
    if args.migrate_skill_links:
        return _run_skill_migrate(args, config, config_path)
    if args.enable_skill and args.disable_skill:
        print("  ❌ --enable-skill 与 --disable-skill 互斥")
        return 2
    if args.enable_skill or args.disable_skill:
        return _run_skill_toggle(args, config, config_path)
    if args.audit_skill_states:
        return _run_skill_audit(args, config, config_path)
    if args.list_skill_states:
        return _run_list_skill_states(args, config, config_path)

    try:
        profile_bundle = load_profile(config, getattr(args, "profile", None), config_path=config_path)
    except Exception as e:
        print(f"  ❌ profile 加载失败: {e}")
        return 2
    profile = profile_bundle["profile"]

    # ================================================================
    # 阶段 1: 验证主 skills 目录路径
    # ================================================================
    try:
        print("")
        print("=" * 60)
        print("  Phase 1: 目录路径验证")
        print("=" * 60)

        dir_check = validate_unified_dir(config)

        if not dir_check["valid"]:
            print(f"\n  {dir_check['message']}\n")
            if dir_check["needs_fix"] and args.fix_skills and not args.dry_run:
                print("  🔧 正在自动修复到 ~/.skills-manager/skills ...")
                fix_result = fix_unified_dir(config_path)
                print(f"  {fix_result['message']}")
                # 重新加载配置
                config = load_config(args.config)
                unified_dir = args.unified_dir or config.get("unified_skills_dir", "~/.skills")
        else:
            print(f"\n  {dir_check['message']}\n")

        expanded_unified = os.path.expanduser(unified_dir)
    except Exception as e:
        print(f"\n  ❌ Phase 1 异常: {e}")
        internal_errors.append(f"Phase 1: {e}")

    # ================================================================
    # 阶段 2: Git 同步（--sync 或 --full 时执行）
    # ================================================================
    git_sync_result = None
    try:
        if args.sync:
            print("")
            print("=" * 60)
            print("  Phase 2: Git 同步")
            print("=" * 60)
            print("")

            if is_git_repo(expanded_unified):
                print(f"  📂 检测到 git 仓库: {expanded_unified}")
                git_sync_result = git_pull_if_needed(expanded_unified, auto=True)
                print(f"\n  {git_sync_result['message']}")
                if git_sync_result.get("changed_files"):
                    print("\n  变更文件:")
                    for line in git_sync_result["changed_files"][:10]:
                        print(f"    {line}")
            else:
                print("  ⏭️ 非 git 仓库，跳过同步")
        # 无 --sync 时不访问远端，也不修改 .git 元数据。
    except Exception as e:
        print(f"\n  ❌ Phase 2 异常: {e}")
        internal_errors.append(f"Phase 2: {e}")

    # ================================================================
    # 阶段 3: 扫描
    # ================================================================
    try:
        print("")
        print("=" * 60)
        print("  Phase 3: Skills 扫描")
        print("=" * 60)

        scan_result = run_scan(
            config_path=args.config,
            auto_discover=args.discover,
        )

        # 输出控制台报告
        print_console_report(scan_result)

        # SKILL.md frontmatter 契约审计：每次运行都做只读校验。
        fm_audit = audit_skill_frontmatter(
            scan_result.get("unified_dir", unified_dir)
        )
        print("")
        print(format_frontmatter_report(fm_audit))
    except Exception as e:
        print(f"\n  ❌ Phase 3 异常: {e}")
        internal_errors.append(f"Phase 3: {e}")

    # 阶段 7: Unified Skills/MCP 统一只读检查。Live probing 默认关，--full 开。
    combined_result = None
    if args.mcp and not args.setup_all:
        try:
            print("")
            print("=" * 60)
            print("  Phase 7: Unified Skills/MCP 统一检查")
            print("=" * 60)
            combined_result = check_agents(config, scan_result, live_probe=args.probe_mcp, profile=profile)
            print(format_combined_report(combined_result))
        except Exception as e:
            print(f"\n  ❌ Phase 7 异常: {e}")
            internal_errors.append(f"Phase 7: {e}")

    if args.fix_mcp:
        print("")
        print("=" * 60)
        print("  Unified MCP repair")
        print("=" * 60)
        # 语义：把所有「纳管端点」都配置到每个支持 MCP 的已安装客户端。
        # 显式 --profile 才限定单端点；否则遍历整个端点库。
        explicit_profile = getattr(args, "profile", None)
        ops_log("fix_mcp_begin", action="fix_mcp", client=args.client, dry_run=bool(args.dry_run))
        try:
            mcp_fix_results = fix_mcp_clients(
                config,
                dry_run=args.dry_run,
                profile=profile if explicit_profile else None,
                client=args.client,
                # 端点库 key：让「是否统一端点」的判定与全端点路径一致
                # （见 fix_mcp_clients 的 unified_name 处理）。
                profile_key=profile_bundle.get("name"),
            )
            marks = {
                "updated": "✅",
                "created": "✅",
                "unchanged": "✅",
                "dry-run": "🔍",
                "not-installed": "⏭️",
                "missing": "⚠️",
                "unsupported": "⏭️",
                "error": "❌",
            }
            for result in mcp_fix_results:
                mark = marks.get(result["status"], "•")
                print(
                    f"  {mark} {result['name']}: {result['status']} - "
                    f"{result['message']} ({result['path']})"
                )
                if result.get("status") == "error":
                    repair_errors.append(
                        f"MCP 修复失败 {result['name']}: {result['message']} ({result['path']})"
                    )
            # MCP 修复的**自身结论**。此前这段结束之后紧跟着 Phase 4 的「变更报告」，
            # 而那份报告统计的是 **skills 扫描**维度（compute_changes 只比对技能扫描
            # 结果），与 MCP 写入毫无关系。它照例打印「✅ 无变化」，紧跟在上面这些
            # updated/created 之后，被直接读成「刚才的修复什么都没做」—— 实测运维时
            # 正是这样被误导的（写盘成功、备份也在，却被判成空跑）。这里补一句只针对
            # MCP 的结果汇总，并用一行提示把两件事在输出上分开。
            _counts: Dict[str, int] = {}
            for result in mcp_fix_results:
                _key = result.get("status", "unknown")
                _counts[_key] = _counts.get(_key, 0) + 1
            if args.dry_run:
                # dry-run 下 fix_mcp_tool 返回 "dry-run"（见 mcp_fixer.py:205），
                # 不是 updated/created；只累加后两者会把真实待写项算成 0。
                _written = _counts.get("dry-run", 0)
                _summary = [f"待写入 {_written}"]
            else:
                _written = _counts.get("updated", 0) + _counts.get("created", 0)
                _summary = [f"已写入 {_written}"]
            for _key in ("unchanged", "dry-run", "not-installed", "missing", "unsupported", "error"):
                if _counts.get(_key):
                    _summary.append(f"{_key} {_counts[_key]}")
            print("")
            print(f"  MCP 修复结果：{'，'.join(_summary)}（共 {len(mcp_fix_results)} 项）")
            if _written and not args.dry_run:
                print("    注：下面的「变更报告」统计 Skills 扫描维度，与本次 MCP 写入无关。")
        except Exception as e:
            print(f"\n  ❌ Unified MCP repair failed: {e}")
            repair_errors.append(f"MCP 修复异常: {e}")

    if args.remove_legacy_mcp:
        print("")
        print("=" * 60)
        print("  Legacy Hermes MCP cleanup")
        print("=" * 60)
        try:
            # 纯删除语义：直接移除旧通道（legacy）条目并备份原配置，不再以
            # "统一端点验证通过"作为前置门槛。删除后若客户端失去唯一连接，
            # 可用 --fix-mcp 重新接入统一端点恢复。
            cleanup_results = remove_legacy_mcp_clients(
                config, dry_run=args.dry_run, profile=profile, client=args.client
            )
            marks = {
                "updated": "✅",
                "unchanged": "✅",
                "dry-run": "🔍",
                "not-installed": "⏭️",
                "missing": "⚠️",
                "unsupported": "⏭️",
                "error": "❌",
            }
            for result in cleanup_results:
                mark = marks.get(result["status"], "•")
                print(
                    f"  {mark} {result['name']}: {result['status']} - "
                    f"{result['message']} ({result['path']})"
                )
        except Exception as e:
            print(f"\n  ❌ Legacy MCP cleanup failed: {e}")
            repair_errors.append(f"Legacy MCP cleanup: {e}")

    # --get-setting / --set-setting 均已在早期出口处理，此处不再重复。

    # ================================================================
    # 阶段 4: 变更追踪
    # ================================================================
    try:
        print("")
        changes = compute_changes(scan_result)
        print(format_change_report(changes))
    except Exception as e:
        print(f"\n  ❌ Phase 4 异常: {e}")
        internal_errors.append(f"Phase 4: {e}")

    # ================================================================
    # 阶段 5: Skills 分布分析（--analyze 或 --full 时执行）
    # ================================================================
    if args.analyze:
        try:
            print("")
            print("  Phase 5: Skills 分布分析")
            print("")

            analysis = get_skills_summary(unified_dir)
            print(format_analysis_report(analysis))

            # 如果有重复项建议，输出到控制台
            if analysis.get("duplicates"):
                print("")
                print("  💡 建议执行整理命令:")
                print("     检查重复技能并手动合并")
                print("")

            # SKILL.md frontmatter 契约审计详情（与 main 报告同源，这里单独成段）。
            print("")
            print(format_frontmatter_report(audit_skill_frontmatter(unified_dir)))
        except Exception as e:
            print(f"\n  ❌ Phase 5 异常: {e}")
            internal_errors.append(f"Phase 5: {e}")

    # ================================================================
    # 阶段 6: 修复（--fix 或 --full 时执行）
    # ================================================================
    if args.fix:
        # FEAT-7 口径：non_agent 客户端（CC Switch 等）不进技能面板，也不代修链接。
        # 与「修复链接」弹窗的预览同源过滤，否则预览显示 6 项、实写按 7 项执行。
        scan_result = _drop_non_agent_rows(scan_result, config_path)
        ops_log("fix_skills_begin", action="fix_skills", client=args.client, dry_run=bool(args.dry_run))
        try:
            print("")
            print("  Phase 6: 自动修复")
            print("")

            fix_result = fix_all(scan_result, dry_run=args.dry_run, client=args.client)
            print_fix_report(fix_result)
            if not args.dry_run and fix_result.get("errors", 0) > 0:
                failed = [
                    d.get("path", "?") for d in fix_result.get("details", [])
                    if d.get("error") and not d.get("error", "").startswith("跳过")
                ]
                repair_errors.append(
                    f"Skills 修复失败 {fix_result.get('errors', 0)} 项: {', '.join(failed) if failed else '见上'}"
                )

            # 修复后重新扫描并保存状态（仅在非 dry-run 时）
            if not args.dry_run:
                print("\n  🔄 重新扫描验证...\n")
                scan_result = run_scan(
                    config_path=args.config,
                    auto_discover=args.discover,
                )
                print_console_report(scan_result)
        except Exception as e:
            print(f"\n  ❌ Phase 6 异常（修复阶段）: {e}")
            internal_errors.append(f"Phase 6: {e}")

    # --setup-all verifies the state after both repair classes have completed.
    if args.setup_all:
        try:
            print("\n  🔄 统一设置后复检 Skills、MCP 和端点能力...\n")
            if not args.dry_run:
                scan_result = run_scan(
                    config_path=args.config,
                    auto_discover=args.discover,
                )
            combined_result = check_agents(
                config, scan_result, live_probe=args.probe_mcp, profile=profile
            )
            print(format_combined_report(combined_result))
        except Exception as e:
            print(f"\n  ❌ Unified post-setup validation failed: {e}")
            internal_errors.append(f"Unified post-setup validation: {e}")

    # ================================================================
    # 阶段 8: Skill 版本检查（--update 或 --full 时执行）
    # ================================================================
    if args.update:
        try:
            print("")
            print("  Phase 8: Skill 全网版本检查")
            print("")

            version_result = check_all_versions(unified_dir)
            print(format_version_report(version_result))

            # 如果有可更新且非 dry-run，询问用户是否更新
            git_upd = version_result.get("git_updatable", 0)
            total_upd = version_result.get("updatable", 0)
            manual_upd = total_upd - git_upd

            if (total_upd > 0
                    and not args.dry_run
                    and not args.no_interactive):
                prompt_parts = []
                if git_upd > 0:
                    prompt_parts.append(f"{git_upd} 个可自动更新（git pull）")
                if manual_upd > 0:
                    prompt_parts.append(f"{manual_upd} 个需手动更新")
                prompt = f"  🔄 {'，'.join(prompt_parts)}。是否执行自动更新？(y/N): "
                answer = input(prompt).strip().lower()
                if answer in ("y", "yes") and git_upd > 0:
                    update_result = git_pull_if_needed(expanded_unified, auto=True)
                    print(f"\n  {update_result['message']}")
            elif (git_upd > 0
                    and not args.dry_run
                    and args.no_interactive):
                # 非交互模式下仅自动更新 git 来源的 skill
                update_result = git_pull_if_needed(expanded_unified, auto=True)
                print(f"\n  {update_result['message']}")
        except Exception as e:
            print(f"\n  ❌ Phase 8 异常: {e}")
            internal_errors.append(f"Phase 8: {e}")

    # ================================================================
    # 阶段 9: 保存当前状态（用于下次变更对比）
    # ================================================================
    if (args.fix_skills and not args.dry_run) or args.clean:
        try:
            state_path = save_current_state(scan_result)
            print(f"\n  📝 状态已保存: {state_path}")
        except Exception as e:
            print(f"\n  ❌ Phase 9 异常: {e}")
            internal_errors.append(f"Phase 9: {e}")

    # ================================================================
    # 阶段 10: 生成 Markdown 报告（--report 或 --full 时执行）
    # ================================================================
    try:
        if args.report:
            report_path = write_markdown_report(
                scan_result,
                combined_result=combined_result,
                frontmatter_audit=audit_skill_frontmatter(
                    scan_result.get("unified_dir", unified_dir)
                ),
            )
            print(f"\n  📄 报告已生成: {report_path}")
    except Exception as e:
        print(f"\n  ❌ 报告生成异常: {e}")
        internal_errors.append(f"报告生成: {e}")

    # ================================================================
    # 阶段 11: 工作区清理（--clean 或 --full 时执行）
    # ⚠️ 必须在所有其他阶段之后执行，确保清理能提交所有变更（包括 state.yaml）
    # ================================================================
    if args.clean:
        try:
            print("")
            print("  Phase 11: 工作区清理")
            print("")

            workspace_dir = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

            # 增强版：一站式清理（提交 + 交互 + 临清）
            clean_result = ensure_workspace_clean(
                workspace_dir,
                interactive=not args.no_interactive,
                commit_msg="chore: workspace cleanup",
                push=args.push,
            )
            print(format_clean_result(clean_result))

            # 如果是一般模式（非交互），也给出提示
            if args.no_interactive and not clean_result.get("final_clean"):
                print("\n  ⚠️ 非交互模式，部分不确定文件已跳过。")
                print("  使用默认模式 (--clean) 可交互确认。")
        except Exception as e:
            print(f"\n  ❌ Phase 11 异常: {e}")
            internal_errors.append(f"Phase 11: {e}")

    print("")
    print("=" * 60)
    print("  ✅ 完成")
    print("=" * 60)
    print("")

    # 阶段二 §7.2 / ADR-10：工具自身运行错误优先于合规判定 → 退出码 2。
    # 修复类写操作失败（repair_errors）同样映射退出码 2，避免"失败恒为 0"。
    total_oops = len(internal_errors) + len(repair_errors)
    if total_oops:
        print(f"\n  ❌ 工具运行存在 {total_oops} 处内部异常/修复失败，退出码 2:")
        for err in internal_errors:
            print(f"    - {err}")
        for err in repair_errors:
            print(f"    - {err}")
        return 2

    # 阶段二退出码：0=全绿，1=存在不合规项（仅当本次运行执行了 unified 检查）。
    # 阶段四：--strict-skill-state 时，启停一致性也纳入判定（设计 §4.4）。
    if combined_result is not None and not result_ok(
        combined_result, strict_skill_state=args.strict_skill_state
    ):
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
