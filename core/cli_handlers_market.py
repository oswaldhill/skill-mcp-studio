"""Skill / 市场域的命令处理器（A1：从 scan.py 抽出）。

拆分动机：这些 ``_run_*`` 处理器原先与其余 40 余个处理器挤在 ``scan.py``
（4744 行）里，``main`` 的分发难以审阅。抽出后 ``scan.py`` 只保留分发与
跨域共享的辅助。

约定：
- 所有函数签名保持 ``(args, config, config_path)`` 或既有形态，不改变调用方；
- 本模块只依赖 ``core/`` 内的模块，**不 import scan.py**（避免循环依赖）；
- 行为由 ``tests/`` 下的既有用例覆盖，拆分不改逻辑。
"""

from __future__ import annotations

import json
import os
import sys
from typing import Any, Dict, List

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "core"))

from scanner import run_scan
from combined_checker import check_agents, format_combined_report
from skill_state import repo_skill_names, skill_link_form
from skill_toggle import disable_skill, enable_skill
from skill_link_migrator import migrate_client_links
from skill_state_auditor import verify_disable_effective, verify_rollback_idempotent
from tool_registry import find_tool, normalized_name
from profile_loader import load_profile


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


def _run_uninstall_skill(args) -> int:
    """卸载技能：调用 `npx skills remove`，并在其后**校验真的删掉了**。

    ## 与 `--delete-skill` 的区别（两者都保留，语义不同）

    | 出口 | 作用 | 何时用 |
    |---|---|---|
    | `--delete-skill` | 软删除：把目录移入 `_trash/`，可找回 | 只想从本仓库移除，保留来源记录 |
    | `--uninstall-skill` | **真卸载**：调 `npx skills remove`，撤掉各客户端链接 | 不想再要这个技能（含 npx 的安装记录） |

    刻意保留两个入口而不是合并：软删除是可逆的，卸载会影响 `npx skills` 的
    lock 与客户端链接，两者风险等级不同，用户应当明确选择。

    ## 三道保护

    1. `dry_run` 只打印计划，不动任何东西
    2. 卸载前要求技能确实在统一库存在（`plan_uninstall` 里查）
    3. 卸载后 `verify_removed` 复查，避免「命令成功但目录还在」

    空名字列表一律拒绝：`npx skills remove` 不带参数会进**交互式选择**，
    在 GUI 子进程里会挂住等输入。
    """
    import json as _json

    from skill_market_ops import execute_plan, plan_uninstall, verify_removed

    names = [args.uninstall_skill]
    plan = plan_uninstall(names)
    if not plan.get("ok"):
        print(f"✗ {plan.get('reason')}", file=sys.stderr)
        return 2

    argv = plan["argv"]
    if args.dry_run:
        print(f"[dry-run] 将执行：npx skills {' '.join(argv)}")
        print(f"[dry-run] 目标技能：{'、'.join(plan['names'])}")
        if plan.get("skipped_missing"):
            print(f"[dry-run] 跳过（统一库无此技能）：{'、'.join(plan['skipped_missing'])}")
        return 0

    # 把进度文件透传给执行器（2026-12-09）。
    # 一次升级有三段真实动作：备份 → 跑 npx → 校验。全都不报的话，
    # 弹窗只能显示「正在执行…」，用户看不出是在推进还是卡住。
    result = execute_plan(plan, progress_path=getattr(args, "progress_file", None))
    check = verify_removed(plan["names"])
    payload = {
        "kind": "uninstall-skill",
        "names": plan["names"],
        "argv": argv,
        "ok": bool(result.get("ok")) and bool(check.get("ok")),
        "command": result,
        "verify": check,
    }
    if args.format == "json":
        print(_json.dumps(payload, ensure_ascii=False, indent=2))
    else:
        for n in check.get("removed") or []:
            print(f"✓ 已卸载 {n}")
        for n in check.get("remaining") or []:
            print(f"✗ 仍存在 {n}（命令可能成功但目录未删）", file=sys.stderr)
    return 0 if payload["ok"] else 2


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
    from skill_market import check_updates, featured, list_installed, read_sources, search

    want_json = getattr(args, "format", None) == "json"
    try:
        if args.market == "sources":
            payload = read_sources()
        elif args.market == "list":
            payload = list_installed()
        elif getattr(args, "market_featured", False):
            payload = featured()
        elif args.market == "search":
            if not args.market_query:
                print("  ❌ --market search 需要 --market-query <词>")
                return 2
            # 作者限定透传（2026-12-01）：`npx skills find --owner` 支持按
            # 组织过滤，是当前最接近「分类浏览」的可用能力。
            payload = search(args.market_query,
                             owner=getattr(args, "market_owner", None))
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

    # dry-run 必须**在 --yes 之前**判定（2026-12-06 修）。
    #
    # ## 原来的 bug
    #
    # 这里只检查 `--yes`，**完全不认 `--dry-run`**。于是
    # `--market-install xxx --yes --dry-run` 会真的执行安装 ——
    # 用户以为在看预览，实际已经改了本机（实测误装了一个技能）。
    #
    # 为什么排在 --yes 之前：`--dry-run` 的语义是「无论如何都不写」，
    # 优先级高于 `--yes`。即使两者同时给，也必须只打印计划。
    if getattr(args, "dry_run", False):
        want_json_dry = getattr(args, "format", None) == "json"
        if want_json_dry:
            print(json.dumps({**plan, "dry_run": True, "would_run": what,
                              "argv": plan.get("argv") or []},
                             ensure_ascii=False, indent=2))
        else:
            print(f"  [dry-run] {what}（未执行任何写操作）")
            print(f"  命令：npx skills {' '.join(plan.get('argv') or [])}")
            for note in plan.get("notes") or []:
                print(f"    ! {note}")
        return 0

    if not getattr(args, "yes", False):
        print(f"  待执行：{what}")
        print(f"  命令：npx skills {' '.join(plan.get('argv') or [])}")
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


def _run_dsh_market(args) -> int:
    """DSH 插件市场：只读排行 / 分类 / 搜索。

    与技能市场分开一个出口，因为两者的数据源完全不同：
    技能市场查 `npx skills find`（skills.sh），DSH 市场拉 npm 上的
    `dsh-plugin-shop-catalog`（33633 个插件，带 SHA-256 校验分片）。
    """
    from dsh_market import DshMarketError, categories, rank

    want_json = getattr(args, "format", None) == "json"
    try:
        mode = getattr(args, "dsh_market", None)
        if mode == "categories":
            payload = categories()
        elif mode == "search":
            query = getattr(args, "market_query", None) or ""
            if not query.strip():
                print("  --dsh-market search 需要 --market-query <词>", file=sys.stderr)
                return 2
            payload = rank(limit=60, query=query)
        else:
            # featured：默认排行榜
            payload = rank(limit=60)
    except DshMarketError as exc:
        # 目录不可用是**可预期**状态（断网、registry 抖动、校验失败）。
        # 给结构化错误而不是栈，GUI 才能展示成人话。
        if want_json:
            print(json.dumps({"error": str(exc), "results": []}, ensure_ascii=False))
        else:
            print(f"  ✗ DSH 插件市场不可用：{exc}", file=sys.stderr)
        return 2

    if want_json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
        return 0

    if mode == "categories":
        for row in payload.get("categories") or []:
            print(f"  {row['label']:<10} {row['count']:>6}  {row['key']}")
        return 0

    results = payload.get("results") or []
    print(f"  catalog v{payload.get('catalog_version')} · "
          f"共 {payload.get('catalog_count')} 个插件 · 命中 {payload.get('total')}")
    for r in results:
        star = f"★{r['stars']}" if r.get("stars") else "   "
        print(f"  {star:<8} {r['name']:<40} [{r['category_label']}]")
        if r.get("description"):
            print(f"           {r['description'][:90]}")
    return 0


def _run_dsh_plugin_op(args, install: bool) -> int:
    """安装 / 卸载 DSH 插件。写操作，必须先有 --dsh-profile。"""
    from dsh_market import apply_plan, plan_install, plan_uninstall

    name = getattr(args, "dsh_plugin_install" if install else "dsh_plugin_uninstall", None)
    profile = getattr(args, "dsh_profile", None)
    want_json = getattr(args, "format", None) == "json"
    if not profile:
        msg = "需要 --dsh-profile <名字>（如 desktop）；可用 --dsh-plugins 查看现有 profile"
        print(f"  ✗ {msg}", file=sys.stderr)
        return 2

    plan = plan_install(profile, name) if install else plan_uninstall(profile, name)
    if not plan.get("ok"):
        if want_json:
            print(json.dumps(plan, ensure_ascii=False, indent=2))
        else:
            print(f"  ✗ {plan.get('reason')}", file=sys.stderr)
        return 2

    if getattr(args, "dry_run", False):
        if want_json:
            print(json.dumps({**plan, "dry_run": True}, ensure_ascii=False, indent=2))
        else:
            print(f"  [dry-run] {'安装' if install else '卸载'} {plan['name']} → profile {profile}")
            for step in plan.get("steps") or []:
                print(f"    - {step}")
            for note in plan.get("notes") or []:
                print(f"    ! {note}")
        return 0

    result = apply_plan(plan)
    if want_json:
        print(json.dumps(result, ensure_ascii=False, indent=2))
    else:
        if result.get("ok"):
            print(f"  ✓ {result.get('message')}")
        else:
            print(f"  ✗ {result.get('reason') or result.get('message')}", file=sys.stderr)
            if result.get("pnpm", {}).get("stderr"):
                print(f"    pnpm: {result['pnpm']['stderr'][:300]}", file=sys.stderr)
    return 0 if result.get("ok") else 2


def _run_mcp_market(args) -> int:
    """MCP 服务市场：只读浏览 / 搜索官方 registry。"""
    from mcp_market import McpMarketError, featured, search

    want_json = getattr(args, "format", None) == "json"
    try:
        mode = getattr(args, "mcp_market", None)
        if mode == "search":
            query = getattr(args, "market_query", None) or ""
            if not query.strip():
                print("  --mcp-market search 需要 --market-query <词>", file=sys.stderr)
                return 2
            payload = search(query, limit=60)
        else:
            payload = featured(limit=60)
    except McpMarketError as exc:
        if want_json:
            print(json.dumps({"error": str(exc), "results": []}, ensure_ascii=False))
        else:
            print(f"  ✗ MCP 服务市场不可用：{exc}", file=sys.stderr)
        return 2

    if want_json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
        return 0

    results = payload.get("results") or []
    print(f"  命中 {payload.get('total')} 条（来源 registry）")
    for r in results:
        kind = "远程" if r.get("install_kind") == "remote" else "本地包"
        print(f"  [{kind}] {r['key']:<32} {r.get('name', '')[:40]}")
        if r.get("description"):
            print(f"           {r['description'][:88]}")
    return 0


def _run_mcp_market_install(args) -> int:
    """把一个 registry 服务写成端点库条目。

    ## 落到哪里

    `--add-endpoint` 的同一套写入通道（端点库 = profile 的 endpoints 段）。
    远程服务写 `url` + `transport=streamable-http`；本地包写
    `command` + `args` + `transport=stdio`。

    ## 不自动注入客户端配置

    装进端点库 ≠ 已在各客户端生效 —— 还需要 `--fix-mcp` 把端点写进各客户端。
    这一步刻意分开：用户可能想先看看端点库，再决定给哪些客户端接。
    """
    import subprocess

    from mcp_market import McpMarketError, describe

    name = getattr(args, "mcp_market_install", None)
    want_json = getattr(args, "format", None) == "json"
    try:
        row = describe(name)
    except McpMarketError as exc:
        print(f"  ✗ 市场不可用：{exc}", file=sys.stderr)
        return 2
    if not row:
        msg = f"registry 里找不到 {name}（先用 --mcp-market search 确认名字）"
        if want_json:
            print(json.dumps({"ok": False, "reason": msg}, ensure_ascii=False))
        else:
            print(f"  ✗ {msg}", file=sys.stderr)
        return 2

    plan = {
        "ok": True,
        "action": "mcp-market-install",
        "registry_name": row.get("registry_name"),
        "key": row.get("key"),
        "transport": row.get("transport"),
        "url": row.get("url"),
        "command": row.get("command"),
        "args": row.get("args"),
        "env_required": [e["name"] for e in (row.get("env") or []) if e.get("required")],
    }

    if getattr(args, "dry_run", False):
        if want_json:
            print(json.dumps({**plan, "dry_run": True}, ensure_ascii=False, indent=2))
        else:
            print(f"  [dry-run] 将写入端点库：{plan['key']}")
            print(f"    transport={plan['transport']}")
            if plan["url"]:
                print(f"    url={plan['url']}")
            if plan["command"]:
                print(f"    command={plan['command']} {' '.join(plan['args'] or [])}")
            if plan["env_required"]:
                print(f"    需要环境变量（安装后自行配置）：{', '.join(plan['env_required'])}")
            print("    注意：写入端点库后，还需 --fix-mcp 才会生效到各客户端")
        return 0

    # 复用既有端点写入通道。
    # `--config` 必须透传：否则子进程会读默认 config.yaml，把端点写进
    # **真实** 配置 —— 用户用 `--config` 指定其它配置时会被静默忽略。
    argv = [sys.executable, "scan.py"]
    cfg_path = getattr(args, "config", None)
    if cfg_path:
        argv += ["--config", str(cfg_path)]
    argv += ["--add-endpoint", plan["key"],
             "--endpoint-name", row.get("name") or plan["key"],
             "--endpoint-transport", plan["transport"]]
    if plan["transport"] == "stdio":
        argv += ["--endpoint-command", plan["command"] or ""]
        for a in (plan["args"] or []):
            # 必须用 `--endpoint-arg=VALUE` 形式：registry 的 args 里常有
            # `-y` 这类以短横线开头的值，argparse 会把它当成选项而报 usage 错。
            argv.append(f"--endpoint-arg={a}")
    else:
        argv += ["--endpoint-url", plan["url"] or ""]

    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    try:
        proc = subprocess.run(argv, cwd=here, capture_output=True, text=True, timeout=120)
    except (OSError, subprocess.SubprocessError) as exc:
        print(f"  ✗ 调用写入命令失败：{exc}", file=sys.stderr)
        return 2

    ok = proc.returncode == 0
    out = {
        "ok": ok,
        "action": "mcp-market-install",
        "key": plan["key"],
        "registry_name": plan["registry_name"],
        "transport": plan["transport"],
        "next_step": "端点已入库；用 --fix-mcp 把它写进各客户端配置",
        "stdout": (proc.stdout or "")[-600:],
        "stderr": (proc.stderr or "")[-600:],
    }
    if want_json:
        print(json.dumps(out, ensure_ascii=False, indent=2))
    elif ok:
        print(f"  ✓ 已写入端点库：{plan['key']}（{plan['transport']}）")
        print(f"    {out['next_step']}")
    else:
        print(f"  ✗ 写入失败：{out['stderr'] or out['stdout']}", file=sys.stderr)
    return 0 if ok else 2


def _run_locale(args, config, config_path) -> int:
    """多语言出口：列语言 / 取字典 / 设语言。

    与市场那些出口不同，这里的「写」只碰 config.yaml 的 settings.language ——
    界面语言是纯展示配置，不涉及任何客户端文件。
    """
    from i18n import (LocaleError, bundle, list_languages, read_setting,
                        set_language)

    want_json = getattr(args, "format", None) == "json"

    if getattr(args, "list_languages", False):
        payload = list_languages()
        payload["current"] = read_setting(config)
        if want_json:
            print(json.dumps(payload, ensure_ascii=False, indent=2))
        else:
            print(f"  当前：{payload['current']}（基准 {payload['base']}）")
            for x in payload["languages"]:
                mark = "*" if x["code"] == payload["current"] else " "
                print(f"   {mark} {x['code']:<8} {x['name']:<12} {x['keys']} 键  [{x['origin']}]")
            print(f"  自定义语言包目录：{payload['custom_dir']}")
        return 0

    if getattr(args, "locale_bundle", None):
        code = args.locale_bundle
        try:
            payload = bundle(code)
        except LocaleError as exc:
            print(f"  ✗ {exc}", file=sys.stderr)
            return 2
        if want_json:
            print(json.dumps(payload, ensure_ascii=False))
        else:
            print(f"  {payload['code']}：{len(payload['messages'])} 键"
                  f"（缺失 {len(payload['missing'])}）")
        return 0

    if getattr(args, "locale_template", None):
        from i18n import LocaleError, template
        code = args.locale_template
        try:
            payload = template(code)
        except LocaleError as exc:
            print(f"  ✗ {exc}", file=sys.stderr)
            return 2
        if want_json:
            print(json.dumps(payload, ensure_ascii=False, indent=2))
        else:
            print(json.dumps(payload, ensure_ascii=False, indent=2))
        return 0

    if getattr(args, "locale_import", None):
        from i18n import LocaleError, import_pack
        path = args.locale_import
        code = getattr(args, "locale_code", None)
        if not code:
            print("  ✗ --locale-import 需要 --locale-code（如 ja / fr / de）",
                  file=sys.stderr)
            return 2
        try:
            with open(path, "r", encoding="utf-8") as f:
                data = json.load(f)
        except OSError as exc:
            print(f"  ✗ 读不到文件：{exc}", file=sys.stderr)
            return 2
        except ValueError as exc:
            print(f"  ✗ JSON 解析失败：{exc}", file=sys.stderr)
            return 2
        try:
            result = import_pack(code, data,
                                 overwrite=bool(getattr(args, "overwrite", False)))
        except LocaleError as exc:
            print(f"  ✗ {exc}", file=sys.stderr)
            return 2
        if want_json:
            print(json.dumps(result, ensure_ascii=False, indent=2))
        else:
            print(f"  ✓ 已导入 {result['code']}：{result['accepted']} 个键"
                  f"（共 {result['total_keys']}），写入 {result['path']}")
            if result["ignored_count"]:
                print(f"    忽略 {result['ignored_count']} 个未知键："
                      f"{', '.join(result['ignored'][:5])}")
        return 0

    if getattr(args, "set_language", None):
        code = args.set_language
        try:
            result = set_language(config, code)
        except LocaleError as exc:
            print(f"  ✗ {exc}", file=sys.stderr)
            return 2
        if getattr(args, "dry_run", False):
            if want_json:
                print(json.dumps({**result, "dry_run": True}, ensure_ascii=False))
            else:
                print(f"  [dry-run] 将把界面语言设为 {result['language']}")
            return 0
        # 走既有通用出口 `--set-setting`（settings 段写入，带备份 + 原子写）。
        # 不自己写配置：那条通道已经处理了备份、overlay、原子写与失败回滚，
        # 这里再实现一遍必然漏掉其中某一步（语言只是纯展示配置，没必要冒险）。
        import subprocess

        here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        # 打包（PyInstaller）后 `sys.executable` 就是 CLI 自己，
        # 再跟一个 "scan.py" 会把脚本名当成**位置参数**传给 argparse，
        # 报 `unrecognized arguments: scan.py`（2026-12-14 真机复现：
        # 语言切换在打包版里 100% 失败，源码版却正常）。
        # 冻结环境下直接调自己，源码运行才需要显式脚本名。
        if getattr(sys, "frozen", False):
            argv = [sys.executable, "--set-setting",
                    f"language={result['language']}"]
        else:
            argv = [sys.executable, "scan.py", "--set-setting",
                    f"language={result['language']}"]
        if getattr(args, "config", None):
            argv += ["--config", str(args.config)]
        try:
            proc = subprocess.run(argv, cwd=here, capture_output=True,
                                  text=True, timeout=120)
        except (OSError, subprocess.SubprocessError) as exc:
            print(f"  ✗ 调用写入命令失败：{exc}", file=sys.stderr)
            return 2
        ok = proc.returncode == 0
        if want_json:
            print(json.dumps({**result, "ok": ok,
                              "stderr": (proc.stderr or "")[-300:]},
                             ensure_ascii=False))
        elif ok:
            print(f"  ✓ 界面语言已设为 {result['language']}（重启界面生效）")
        else:
            print(f"  ✗ 写入失败：{(proc.stderr or proc.stdout or '')[-300:]}",
                  file=sys.stderr)
        return 0 if ok else 2

    print("  ✗ 需要 --list-languages / --locale-bundle / --set-language 之一", file=sys.stderr)
    return 2


def _run_click_log(args) -> int:
    """交互埋点：追加事件 / 汇总。

    ## 为什么不走 `--format json` 的通用出口

    追加埋点是**高频、静默**的调用（每 2 秒一批）。它必须：
      · 失败不打印任何东西（埋点坏了不该干扰用户）
      · 成功也不打印（否则每批都在终端刷一行）

    因此成功一律 `return 0` 且无输出；只有 `--click-log-summary`
    这种**人工查看**的入口才输出。
    """
    from click_log import append_events, summarize

    if getattr(args, "click_log", None):
        raw = args.click_log
        try:
            payload = json.loads(raw)
        except (ValueError, TypeError):
            return 0          # 埋点解析失败：静默放弃，不打扰用户
        if not isinstance(payload, list):
            payload = [payload] if isinstance(payload, dict) else []
        append_events(payload)
        return 0              # 成功也不输出：这是高频调用

    if getattr(args, "click_log_summary", False):
        data = summarize()
        if getattr(args, "format", None) == "json":
            print(json.dumps(data, ensure_ascii=False, indent=2))
            return 0
        print(f"  交互埋点：{data['total']} 条（{data.get('size_mb', 0)} MB）")
        if data.get("kinds"):
            parts = "，".join(f"{k} {v}" for k, v in sorted(data["kinds"].items()))
            print(f"    按类型：{parts}")
        for row in (data.get("actions") or [])[:10]:
            print(f"    {row['count']:>5}×  {row['action']}")
        # 慢操作（2026-12-04）：用户要的是「哪里点了没立刻反应」
        if data.get("slowest"):
            print(f"  响应最慢的点击（共 {data.get('click_count', 0)} 次，"
                  f"{data.get('slow_count', 0)} 次超 300ms）：")
            for row in data["slowest"][:8]:
                print(f"    {row['dur']:>5}ms  {row['action']:<28} {row['page']}")
        if data.get("path"):
            print(f"    文件：{data['path']}")
        return 0

    return 2


def _run_dsh_profile_delete(args) -> int:
    """删除 DSH profile（先备份再删）/ 只读预检。"""
    from dsh_plugins import delete_profile, plan_profile_delete

    want_json = getattr(args, "format", None) == "json"
    preview = getattr(args, "dsh_profile_delete_preview", None)
    target = getattr(args, "dsh_profile_delete", None)
    home = getattr(args, "dsh_home", None)

    if preview:
        plan = plan_profile_delete(preview, home)
        if want_json:
            print(json.dumps(plan, ensure_ascii=False, indent=2))
        else:
            mark = "可删除" if plan.get("ok") else "不可删除"
            print(f"  {preview}：{mark}")
            print(f"    插件 {plan.get('plugin_count')} 个 · "
                  f"{plan.get('size_bytes', 0) / 1024 / 1024:.1f} MB")
            for r in plan.get("reasons") or []:
                print(f"    ! {r}")
        return 0

    if not target:
        return 2

    result = delete_profile(target, getattr(args, "confirm_name", "") or "", home)
    if want_json:
        print(json.dumps(result, ensure_ascii=False, indent=2))
    else:
        if result.get("ok"):
            print(f"  ✓ {result.get('message')}")
        else:
            print(f"  ✗ {result.get('reason')}", file=sys.stderr)
            if result.get("backup"):
                print(f"    备份仍在：{result['backup']}", file=sys.stderr)
    return 0 if result.get("ok") else 2


# ---------------- AI 接入（2026-12-06）----------------
#
# ## 为什么全部走后端
#
# CSP 是 `connect-src 'none'`（`src-tauri/tauri.conf.json`），
# 前端**发不出任何 HTTP 请求**。所以 AI 调用链是：
#   前端 runCli(["--ai-advise"]) → 本 handler → ai_advisor → curl → LLM
#
# 好处：API key 只存在 `data/ai_config.json`（0600），前端连它都看不到。

def _run_ai(args) -> int:
    """AI 配置 / 自检 / 推荐 / 整理。"""
    from ai_config import (describe, load_config, save_config, test_connection)
    from ai_advisor import _collect_inventory, advise, organize

    want_json = getattr(args, "format", None) == "json"

    def emit(payload):
        if want_json:
            print(json.dumps(payload, ensure_ascii=False, indent=2))
        return payload

    # ---- 写入配置 ----
    if getattr(args, "ai_set", None) is not None or any(
            getattr(args, k, None) for k in
            ("ai_base_url", "ai_api_key", "ai_model", "ai_enable", "ai_disable")):
        cfg = load_config()
        raw = getattr(args, "ai_set", None)
        if raw:
            try:
                patch = json.loads(raw)
                if isinstance(patch, dict):
                    cfg.update(patch)
            except json.JSONDecodeError:
                msg = "--ai-set 需要合法 JSON"
                print(f"  ✗ {msg}", file=sys.stderr)
                return 2
        # 分项参数覆盖 JSON
        if getattr(args, "ai_base_url", None):
            cfg["base_url"] = args.ai_base_url
        if getattr(args, "ai_api_key", None):
            cfg["api_key"] = args.ai_api_key
        if getattr(args, "ai_model", None):
            cfg["model"] = args.ai_model
        if getattr(args, "ai_enable", False):
            cfg["enabled"] = True
        if getattr(args, "ai_disable", False):
            cfg["enabled"] = False

        res = save_config(cfg)
        if not res.get("ok"):
            print(f"  ✗ 保存失败：{res.get('reason')}", file=sys.stderr)
            return 2
        payload = {"ok": True, "config": res["config"]}
        if want_json:
            emit(payload)
        else:
            c = res["config"]
            print(f"  ✓ 已保存：enabled={c.get('enabled')} "
                  f"model={c.get('model')} key={c.get('api_key') or '(未设置)'}")
        return 0

    # ---- 模型规格（2026-12-08）----
    #
    # ## 为什么要有这个出口
    # 用户接一个新端点 / 新模型时，规格表里可能没有它。
    # 这时需要知道「这个模型到底能吃多少」，否则预算只能拍脑袋。
    #
    # ## 两条出口
    # · `--ai-model-spec`：只查看（表 → 缓存 → 名称推断），零成本
    # · `--ai-probe-model`：主动探测（会烧 token，需显式触发）
    if getattr(args, "ai_model_spec", False) or getattr(args, "ai_probe_model", False):
        from model_specs import (UNKNOWN, describe as _describe,
                                 discover as _discover, get_cached,
                                 get_spec, guess_from_name, probe_context)

        cfg = load_config()
        base_url = str(cfg.get("base_url") or "")
        # 支持「预览指定模型」：设置页切换时不必先保存（2026-12-08）
        model = str(getattr(args, "ai_spec_for", None) or cfg.get("model") or "")
        api_key = str(cfg.get("api_key") or "")

        if getattr(args, "ai_probe_model", False):
            if not api_key:
                msg = "探测需要 API Key，请先配置"
                print(f"  ✗ {msg}", file=sys.stderr)
                return 2
            print(f"  正在探测 {model} …（递增大输入，会消耗 token）",
                  file=sys.stderr)
            res = probe_context(base_url, api_key, model)
            if not res.get("ok"):
                print(f"  ✗ 探测失败：{res.get('tried')}", file=sys.stderr)
                return 1
            from model_specs import ModelSpec, put_cached
            ctx = int(res["context_window"])
            spec = ModelSpec(
                context_window=ctx,
                max_output=min(32_768, max(4096, ctx // 8)),
                source="主动探测（下界）",
                note="端点为实测可用上限的下界",
            )
            put_cached(base_url, model, spec)
            payload = {"ok": True, "spec": _describe(model), "probe": res}
            if want_json:
                emit(payload)
            else:
                print(f"  ✓ 探测完成：上下文 ≥ {ctx:,} token")
                for t_ in res.get("tried") or []:
                    mark = "✓" if t_.get("ok") else "✗"
                    print(f"    {mark} 目标 {t_.get('want'):>8,}  "
                          f"实用 {t_.get('used', '-')}")
            return 0

        # 只查看：走完整发现链（不含探测）
        spec_cached = get_cached(base_url, model)
        spec_builtin = get_spec(model)
        guessed = guess_from_name(model)
        final = _discover(base_url, api_key, model, allow_probe=False)
        # 用 `final`（已走完四级发现链）而不是 `_describe(model)`。
        #
        # ## 为什么
        # `_describe()` 内部只查内置表与配置覆盖，**不走名称推断** ——
        # 于是 `--ai-spec-for llama-3.1-128k` 会报 32K（UNKNOWN），
        # 而 `discover()` 明明能正确推断出 128K。
        # 两者不一致会让设置页显示错误容量。
        payload = {
            "ok": True,
            "model": model,
            "base_url": base_url,
            "spec": {
                "model": model,
                "context_window": final.context_window,
                "max_output": final.max_output,
                "output_budget": final.pick_output_budget(),
                "input_budget": final.pick_input_budget(),
                "source": final.source,
                "note": final.note,
            },
            "resolved_by": final.source,
            "sources": {
                "builtin": None if spec_builtin is UNKNOWN
                           else {"context_window": spec_builtin.context_window,
                                 "max_output": spec_builtin.max_output,
                                 "source": spec_builtin.source},
                "cached": None if not spec_cached
                          else {"context_window": spec_cached.context_window,
                                "max_output": spec_cached.max_output},
                "name_guess": None if not guessed
                              else {"context_window": guessed.context_window,
                                    "max_output": guessed.max_output},
            },
            "hint": ("规格来自内置厂商表" if final.source.startswith(("DeepSeek", "阿里云"))
                     else "规格来自缓存，是你之前探测的结果" if "缓存" in final.source
                     else "规格来自模型名推断，可靠性中等，建议核对官方文档"
                     if "推断" in final.source
                     else "表里没有这个模型，也未探测。"
                          "可运行 --ai-probe-model 探测，"
                          "或在配置里用 context_window / max_output_tokens 手动指定"),
        }
        if want_json:
            emit(payload)
        else:
            s = payload["spec"]
            print(f"  模型      {model}")
            print(f"  上下文    {s['context_window']:,}")
            print(f"  最大输出  {s['max_output']:,}")
            print(f"  解析方式  {payload['resolved_by']}")
            print(f"  提示      {payload['hint']}")
        return 0

    # ---- 现状 ----
    if getattr(args, "ai_status", False):
        d = describe()
        if want_json:
            emit({"ok": True, **d})
        else:
            print(f"  已配置: {'是' if d['configured'] else '否'}")
            print(f"  已启用: {'是' if d['enabled'] else '否'}")
            print(f"  端点:   {d['base_url']}")
            print(f"  模型:   {d['model']}")
            print(f"  Key:    {d['api_key'] or '(未设置)'}")
            print(f"  可用:   {'是' if d['ready'] else '否'}")
        return 0

    # ---- 拉模型列表 ----
    if getattr(args, "ai_models", False):
        from ai_config import list_models
        r = list_models()
        if want_json:
            emit({"ok": bool(r.get("ok")), **r})
        else:
            if r.get("ok"):
                print(f"  共 {r.get('count')} 个模型：")
                for m in (r.get("models") or []):
                    print(f"    {m}")
            else:
                print(f"  ✗ {r.get('reason')}", file=sys.stderr)
        return 0 if r.get("ok") else 2

    # ---- 自检 ----
    if getattr(args, "ai_test", False):
        r = test_connection()
        if want_json:
            emit({"ok": bool(r.get("ok")), **r})
        else:
            if r.get("ok"):
                print(f"  ✓ 连通：{r.get('reply')}")
            else:
                print(f"  ✗ {r.get('reason')}", file=sys.stderr)
        return 0 if r.get("ok") else 2

    # ---- 赞踩（弱信号）----
    if getattr(args, "ai_vote", None):
        from ai_prefs import add_turn
        # 记成一条 assistant 角色的短消息，不污染对话展示（前端按 text 前缀隐藏）
        add_turn("vote", args.ai_vote)
        if want_json:
            emit({"ok": True, "vote": args.ai_vote})
        else:
            print(f"  ✓ 已记录：{args.ai_vote}")
        return 0

    # ---- 反馈 / 偏好 ----
    if getattr(args, "ai_feedback", None):
        from ai_advisor import apply_feedback
        # 前端可附上现状摘要（--ai-inv-json），让 AI 回答时能引用真实数据
        _inv = None
        _raw_inv = getattr(args, "ai_inv_json", None)
        if _raw_inv:
            try:
                _inv = json.loads(_raw_inv)
            except json.JSONDecodeError:
                _inv = None
        # 图片（2026-12-09）：前端把 dataURL 数组序列化成 JSON 传过来。
        _imgs = None
        _raw_imgs = getattr(args, "ai_images", None)
        if _raw_imgs:
            try:
                _parsed = json.loads(_raw_imgs)
                if isinstance(_parsed, list):
                    _imgs = [x for x in _parsed if isinstance(x, str)]
            except json.JSONDecodeError:
                _imgs = None
        # 工具调用（2026-12-10）：用户在界面上开了「允许动手」时走带工具
        # 的路径，否则仍是纯对话 —— 保守默认，不让模型意外删东西。
        _confirm = None
        _raw_confirm = getattr(args, "ai_confirm_tool", None)
        if _raw_confirm:
            try:
                _p = json.loads(_raw_confirm)
                if isinstance(_p, dict) and _p.get("tool"):
                    _confirm = _p
            except json.JSONDecodeError:
                _confirm = None

        if getattr(args, "ai_tools", False):
            from ai_advisor import chat_with_tools
            r = chat_with_tools(args.ai_feedback, inv=_inv, images=_imgs,
                                confirm_tool=_confirm,
                                stream_file=getattr(args, "ai_stream_file", None))
        else:
            r = apply_feedback(args.ai_feedback, inv=_inv, images=_imgs,
                               stream_file=getattr(args, "ai_stream_file", None))
        if want_json:
            emit(r)
        else:
            par = r.get("parsed") or {}
            print(f"  [{par.get('source')}] 已记录")
            if par.get("exclude"):
                print(f"    否决: {'、'.join(par['exclude'])}")
            if par.get("include"):
                print(f"    要求: {'、'.join(par['include'])}")
            if par.get("notes"):
                print(f"    说明: {par['notes']}")
            if par.get("reason"):
                print(f"    ! {par['reason']}")
        return 0

    if getattr(args, "ai_prefs", False):
        from ai_prefs import digest
        d = digest()
        if want_json:
            emit({"ok": True, **d})
        else:
            print(f"  否决: {'、'.join(d['exclude']) or '（无）'}")
            print(f"  要求: {'、'.join(d['include']) or '（无）'}")
            print(f"  说明: {d['notes'] or '（无）'}")
            print(f"  对话: {d['history_count']} 轮")
        return 0

    # 给最后一条 assistant 补结构化字段（2026-12-11）。
    # 前端拿到分析结果时，`--ai-feedback` 那轮已经结束、历史写完了，
    # 只能追加修改，否则「结论」和「对话」会分属两处、重启后不一致。
    _turn_extra = getattr(args, "ai_turn_extra", None)
    if _turn_extra:
        from ai_prefs import attach_extra as _attach
        _key, _raw = _turn_extra[0], _turn_extra[1]
        try:
            _val = json.loads(_raw)
        except json.JSONDecodeError as exc:
            print(json.dumps({"ok": False, "reason": f"JSON 解析失败：{exc}"},
                             ensure_ascii=False))
            return 1
        print(json.dumps(_attach(_key, _val), ensure_ascii=False))
        return 0

    if getattr(args, "ai_history_clear", False):
        # 只清对话历史，保留约束（2026-12-09 用户要求）。
        #
        # ## 用户的规则
        # > 要么就是一直有，每次打开都一直有；
        # > 要么就是每次关闭再打开之后都是全新的。
        # > 而不应该是一开始没有，在我输入了一个信息之后，
        # > 又把之前的聊天记录都导出来。
        #
        # 取「每次打开都是全新的」—— 用户在 App 启动时调本命令。
        # 约束（exclude / include / notes）是**设置**，不是聊天记录，
        # 不应该跟着清掉。
        from ai_prefs import load, save
        cur = load()
        r = save({
            "exclude": cur.get("exclude") or [],
            "include": cur.get("include") or [],
            "notes": cur.get("notes") or "",
            "history": [],
        })
        if want_json:
            emit({"ok": bool(r.get("ok"))})
        else:
            print("  ✓ 已清空对话历史（约束保留）" if r.get("ok")
                  else f"  ✗ {r.get('reason')}")
        return 0 if r.get("ok") else 2

    if getattr(args, "ai_prefs_reset", False):
        from ai_prefs import save
        r = save({"exclude": [], "include": [], "history": [], "notes": ""})
        if want_json:
            emit({"ok": bool(r.get("ok"))})
        else:
            print("  ✓ 已清空偏好与对话历史" if r.get("ok") else f"  ✗ {r.get('reason')}")
        return 0 if r.get("ok") else 2

    # ---- 只采集 ----
    if getattr(args, "ai_inventory", False):
        inv = _collect_inventory()
        if want_json:
            emit({"ok": True, "inventory": inv})
        else:
            print(f"  技能 {inv['skill_count']} 个 · 客户端 {len(inv['clients'])} 个")
            print(f"  领域: {inv['domains']}")
            print(f"  MCP: {[e['name'] for e in inv['mcp_endpoints']]}")
            print(f"  DSH 插件 {len(inv['dsh_plugins'])} 个 · profile {inv['dsh_profile_count']} 个")
        return 0

    # 前端可附上现状摘要（--ai-inv-json），让分析引用真实数据（2026-12-09）。
    #
    # ## 为什么三个命令都要收
    # 上一版只在 `--ai-feedback` 里解析 `--ai-inv-json`，
    # `--ai-advise` / `--ai-organize` 完全忽略它 —— 于是：
    # · 前端明明把 inventory 传了过来
    # · 后端仍自己 `_collect_inventory()`
    # · 采集在打包环境里走子进程，慢且常拿不到数据
    # · 模型看到「清单未读取」，只能回「等我跑完」，然后什么都不跑
    #
    # 用户看到的就是「回答到一半停了」。
    _inv_for_analysis = None
    _raw_inv2 = getattr(args, "ai_inv_json", None)
    if _raw_inv2:
        try:
            _inv_for_analysis = json.loads(_raw_inv2)
        except json.JSONDecodeError:
            _inv_for_analysis = None

    # ---- 推荐 ----
    if getattr(args, "ai_advise", False):
        r = advise(inv=_inv_for_analysis,
                   stream_file=getattr(args, "ai_stream_file", None))
        if want_json:
            emit(r)
        else:
            print(f"  [{r.get('source')}] {r.get('summary') or r.get('reason') or ''}")
            for rec in (r.get("recommendations") or []):
                print(f"    [{rec.get('priority','?')}] {rec.get('domain')}: "
                      f"{rec.get('package')}")
                if rec.get("why"):
                    print(f"           {rec['why']}")
        return 0

    # ---- 整理 ----
    if getattr(args, "ai_organize", False):
        r = organize(inv=_inv_for_analysis,
                     stream_file=getattr(args, "ai_stream_file", None))
        if want_json:
            emit(r)
        else:
            print(f"  [{r.get('source')}] {r.get('summary') or r.get('reason') or ''}")
            for f in (r.get("findings") or []):
                print(f"    [{f.get('type')}/{f.get('risk')}] "
                      f"{', '.join(f.get('skills') or [])[:60]}")
                if f.get("action"):
                    print(f"           → {f['action']}")
        return 0

    return 2
