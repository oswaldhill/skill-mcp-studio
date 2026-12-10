"""AI 顾问的工具集：让模型**真的能执行**，而不是只给清单（2026-12-10）。

## 用户要求

> 这里的 AI 助手需要有实际操作的能力，你需要自己制定一个 skill，
> 然后可以调用你目前所有的 CLI 能力

## 设计原则

**1. 只暴露「有明确授权边界」的命令**

不是把 40 多个写操作全丢给模型。挑选标准：
· 语义单一（一个工具只做一件事，不做「运维大杂烩」）
· 可预演（能 `--dry-run` 看到将要发生什么）
· 可恢复（优先软删除；真卸载单独标注风险）

**2. 破坏性操作必须二次确认**

模型可以**提议**删除，但不能自己确认。流程是：

    模型调 remove_skills(..., confirm=false)
      → 后端只做 dry-run，返回「将要删除这 4 个」
      → 界面显示确认按钮
      → 用户点确认
      → 前端用 confirm=true 再调一次

模型**没有**跳过确认的路径 —— 参数由前端在用户点击后才置 true。

**3. 白名单在 Rust 侧也要有**

`run_cli` 的子命令白名单是最后一道闸。本模块产出的命令必须都在
`ALLOWED` 里，否则会在运行时被拒。

## 与 ai_advisor 的关系

`ai_advisor._chat_with_user` 负责「说话」；
本模块负责「动手」。两者通过 `tool_calls` 协议衔接：
模型返回 `tool_calls` → 执行 → 结果回灌 → 模型继续说到没有工具调用为止。
"""

from __future__ import annotations

import json
from typing import Any, Dict, List

#: 工具定义（OpenAI function-calling 格式）。
#:
#: `description` 写给模型看，必须说清「什么时候该用」与「什么时候不该用」——
#: 模型经常在「用户只是问一下」的时候就去删东西。
TOOLS: List[Dict[str, Any]] = [
    {
        "type": "function",
        "function": {
            "name": "list_skills",
            "description": (
                "列出现有技能（只读）。需要确认某个技能是否存在、"
                "或要看某领域的全部技能时用它。不要用记忆回答「有没有装 X」。"
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "keyword": {
                        "type": "string",
                        "description": "按名称过滤（子串匹配，不区分大小写）。留空=全部。",
                    },
                },
                "required": [],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "remove_skills",
            "description": (
                "软删除技能（移入 _trash 可找回）。**只在一项操作里用**："
                "用户明确要删除某些技能时。"
                "\n\n必须先用 confirm=false 调用预览，把结果告诉用户；"
                "用户在下一次回复里明确同意后，前端会自动用 confirm=true 重放。"
                "\n\n不要在用户只是「咨询」「询问哪些可以删」时调用 —— 那种情况"
                "用 list_skills 回答即可。"
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "names": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "要删除的技能名，必须与 list_skills 返回的名字完全一致。",
                    },
                    "reason": {
                        "type": "string",
                        "description": "一句话说明为什么删（会显示在确认卡片上）。",
                    },
                },
                "required": ["names"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "upgrade_skills",
            "description": (
                "升级技能到上游最新版（写操作，会自动备份）。"
                "用户说「更新/升级过时的」时用。"
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "names": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "要升级的技能名。",
                    },
                },
                "required": ["names"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "install_skill",
            "description": (
                "安装技能（写操作）。用户明确说「装这个」时用。"
                "包名形如 `owner/repo@skill`。"
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "package": {
                        "type": "string",
                        "description": "包名，形如 owner/repo@skill。",
                    },
                },
                "required": ["package"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "fix_skill_links",
            "description": (
                "修复技能链接（写操作，带备份）。用户说「修一下」「链接坏了」时用。"
            ),
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "check_updates",
            "description": "检查哪些技能有上游更新（只读，联网）。回答「哪些过时」时用。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
]


def _names_param(args: Dict[str, Any]) -> List[str]:
    """把 names 参数规范成非空字符串列表。"""
    raw = args.get("names")
    if isinstance(raw, str):
        raw = [raw]
    if not isinstance(raw, list):
        return []
    return [str(x).strip() for x in raw if str(x).strip()]


def build_command(name: str, args: Dict[str, Any], *,
                  confirm: bool) -> Dict[str, Any]:
    """把一次工具调用翻译成 CLI argv。

    Returns:
        {"ok": True, "argv": [...], "preview": bool, "summary": str}
        或 {"ok": False, "reason": str}

    `preview=True` 表示这次只预览（带 `--dry-run`），不落盘。
    """
    a = args or {}

    if name == "list_skills":
        # 只读。**必须用 `--management`** —— `--skills` 输出的是端点审计
        # 结果（results 里是 profile/endpoint/probe），不是技能清单。
        # 这个坑实测踩过：用 --skills 时 list_skills 永远返回 0 条，
        # 模型于是说「查了 lark-note，返回 0 条」—— 看起来像技能不存在。
        return {"ok": True, "argv": ["--management", "--format", "json"],
                "preview": False, "summary": "列出技能"}

    if name == "check_updates":
        return {"ok": True, "argv": ["--update", "--format", "json"],
                "preview": False, "summary": "检查技能更新"}

    if name == "remove_skills":
        names = _names_param(a)
        if not names:
            return {"ok": False, "reason": "names 为空：不知道要删什么"}
        # 一次 CLI 只能删一个，所以这里返回多个 argv 由调用方逐个跑。
        # `--delete-skill` **不认** `--format json`（实测输出是文本），
        # 所以这里不加那个参数 —— 加了也不生效，反而让人误以为有结构化输出。
        argv_list = [["--delete-skill", n] for n in names]
        if not confirm:
            for one in argv_list:
                one.insert(3, "--dry-run")
        return {
            "ok": True, "argv_list": argv_list, "preview": not confirm,
            "summary": f"{'预览' if not confirm else '删除'} {len(names)} 个技能",
            "names": names,
        }

    if name == "upgrade_skills":
        names = _names_param(a)
        if not names:
            return {"ok": False, "reason": "names 为空"}
        argv_list = [["--market-upgrade", n, "--yes", "--format", "json"] for n in names]
        if not confirm:
            for one in argv_list:
                one.insert(3, "--dry-run")
        return {
            "ok": True, "argv_list": argv_list, "preview": not confirm,
            "summary": f"{'预览' if not confirm else '升级'} {len(names)} 个技能",
            "names": names,
        }

    if name == "install_skill":
        pkg = str(a.get("package") or "").strip()
        if not pkg:
            return {"ok": False, "reason": "package 为空"}
        one = ["--market-install", pkg, "--yes", "--format", "json"]
        if not confirm:
            one.insert(3, "--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '安装'} {pkg}"}

    if name == "fix_skill_links":
        one = ["--fix-skills", "--format", "json"]
        if not confirm:
            one.insert(1, "--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '修复'}技能链接"}

    return {"ok": False, "reason": f"未知工具 {name!r}"}


#: 破坏性工具：确认前一律只做 dry-run
DESTRUCTIVE = frozenset({"remove_skills", "upgrade_skills", "install_skill",
                         "fix_skill_links"})


def is_destructive(name: str) -> bool:
    return name in DESTRUCTIVE


# ── 工具执行与循环 ────────────────────────────────────────────────────

#: 单次对话最多几轮工具调用。
#:
#: 防死循环：模型可能反复调「查一下 → 还是不确定 → 再查」。
#: 实测查-删-确认的正常路径 2-3 轮足够。
MAX_ROUNDS = 4


def _run_argv(argv: List[str], runner) -> Dict[str, Any]:
    """跑一条 CLI 命令并解析 JSON。

    `runner(argv)` 由调用方注入（生产用 subprocess，测试用假实现）。
    """
    try:
        code, out, err = runner(argv)
    except Exception as exc:  # noqa: BLE001
        return {"ok": False, "reason": f"执行失败：{exc}", "argv": argv}
    payload: Any = None
    try:
        payload = json.loads(out or "{}")
    except Exception:  # noqa: BLE001
        payload = None
    # 有些子命令不实现 `--format json`（例如 `--delete-skill`），
    # 输出是给人看的文本。此时按「退出码 + 文本」判定，
    # 不能因为解析不出 JSON 就当失败 —— 那会让模型以为「删不掉」。
    ok = code == 0 and (payload is None or payload.get("ok") is not False)
    return {
        "ok": ok,
        "code": code,
        "data": payload,
        "text": "" if payload is not None else str(out or "")[:1200],
        "stderr": str(err or "")[:400],
        "argv": argv,
    }


def summarize_tool_result(name: str, res: Dict[str, Any],
                          keyword: str = "") -> Dict[str, Any]:
    """把 CLI 的原始返回压成模型能读的小结构。

    ## 为什么必须压
    `--skills` 的完整返回有 160 个技能、200KB JSON。直接回灌给模型
    会瞬间吃掉上下文，而且大部分字段它不需要（路径、mtime、链接类型）。
    """
    d = res.get("data") or {}

    if name == "list_skills":
        # `--management` 的清单在 `skills.skills`（名字数组）。
        seg = d.get("skills") or {}
        rows = seg.get("skills") if isinstance(seg, dict) else seg
        rows = rows or []
        names = []
        for s in rows:
            n = s.get("name") if isinstance(s, dict) else str(s)
            if not n:
                continue
            if keyword and keyword.lower() not in str(n).lower():
                continue
            names.append(str(n))
        return {"ok": res.get("ok"), "count": len(names),
                "total": len(rows), "names": names[:80]}

    if name == "check_updates":
        ups = d.get("updates") or d.get("skills") or []
        out = []
        for u in ups[:40]:
            if isinstance(u, dict) and (u.get("has_update") or u.get("latest")):
                out.append({"name": u.get("name"), "latest": u.get("latest")})
        return {"ok": res.get("ok"), "count": len(out), "updates": out}

    # 写操作：只回状态与原因，不回整个 payload
    out = {"ok": res.get("ok")}
    for k in ("status", "changed", "backup", "reason", "dry_run", "trash"):
        if isinstance(d, dict) and k in d:
            out[k] = d[k]
    # 非 JSON 输出（如 `--delete-skill`）：把文本带回去，
    # 但要裁短 —— 完整输出里有路径，模型不需要那么多。
    txt = str(res.get("text") or "").strip()
    if txt:
        out["detail"] = txt[:400]
        # 文本里出现 dry-run 标记时，也视作预览态
        if "dry-run" in txt and "dry_run" not in out:
            out["dry_run"] = True
    if not out.get("ok"):
        out["reason"] = (d.get("reason") if isinstance(d, dict) else None) \
            or res.get("stderr") or "未知原因"
    return out


def execute(name: str, args: Dict[str, Any], *, confirm: bool,
            runner, keyword: str = "") -> Dict[str, Any]:
    """执行一次工具调用，返回给模型看的结果。

    Returns:
        {
          "ok": bool,
          "preview": bool,          # 是否需要用户确认
          "summary": str,           # 给人看的短句
          "results": [...],         # 每条命令的结果
          "pending": {...}|None,    # 预览待确认时，前端据此渲染确认卡
        }
    """
    plan = build_command(name, args, confirm=confirm)
    if not plan.get("ok"):
        return {"ok": False, "preview": False,
                "summary": plan.get("reason") or "无法执行",
                "results": [], "pending": None}

    argv_list = plan.get("argv_list") or [plan.get("argv")]
    results = []
    for argv in argv_list:
        if not argv:
            continue
        res = _run_argv(argv, runner)
        results.append(summarize_tool_result(name, res, keyword=keyword))

    ok = all(r.get("ok") for r in results) if results else False
    preview = bool(plan.get("preview"))

    return {
        "ok": ok,
        "preview": preview,
        "summary": plan.get("summary") or name,
        "results": results,
        "pending": ({
            "tool": name,
            "args": args,
            "summary": plan.get("summary"),
        } if preview else None),
    }
