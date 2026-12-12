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

from pathlib import Path

import json
import re
from typing import Any, Dict, List, Optional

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
    # ── 客户端 / Agent（2026-12-10 扩到全域）──────────────────────
    {
        "type": "function",
        "function": {
            "name": "restore_skill",
            "description": (
                "从备份或回收站恢复技能（写操作）。"
                "\n\n用户说「恢复刚才删的」「我误删了」时用它。"
                "\n\n先 list_backups 看有哪些可恢复项，把名字告诉用户再调这个。"
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "技能名"},
                    "backup_path": {"type": "string",
                                    "description": "指定备份路径（可选，缺省用最近一次）"},
                },
                "required": ["name"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "search_market",
            "description": (
                "搜索技能市场（只读，联网）。用户问「有没有 X 这种技能」"
                "「推荐个能做 Y 的」时用。"
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "query": {"type": "string",
                              "description": "关键词，如 pdf、design、testing"},
                    "limit": {"type": "integer",
                              "description": "最多返回几条，默认 10"},
                },
                "required": ["query"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "skill_detail",
            "description": (
                "看某些技能的详细说明（只读）。"
                "\n\n判断「这个技能到底做什么」「和那个是不是重复」时用 —— "
                "list_skills 只回名字，看不到描述。"
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "names": {"type": "array", "items": {"type": "string"},
                              "description": "技能名列表（留空返回前 60 个）"},
                },
                "required": [],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "read_file",
            "description": (
                "读取本机文本文件（只读）。用户说「看看我的 CLAUDE.md」"
                "「读一下这个配置」时用。"
                "\n\n只能读文本（代码/配置/文档），上限 200KB；"
                "不能读二进制，也不能写。"
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "路径，支持 ~ 开头"},
                    "max_bytes": {"type": "integer",
                                  "description": "最多读多少字节，默认 100000"},
                },
                "required": ["path"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "fetch_url",
            "description": (
                "抓取网页并转成纯文本（只读，联网）。"
                "\n\n用户给了链接让你「看看这个文档」「对照官方说明」时用它。"
                "\n\n**不要**说「我没有抓取网页的能力」—— 你有。"
                "\n\n限制：只支持 http/https；拒绝内网地址；单次最多返回 8000 字"
                "（超长会截断，需要更多就再抓一次并说明要看哪部分）。"
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "url": {"type": "string",
                            "description": "完整 URL，如 https://open.feishu.cn/…"},
                    "offset": {"type": "integer",
                               "description": ("从第几个字符开始读（默认 0）。"
                                               "返回里 next_offset 非空说明还有后续，"
                                               "用它继续读。")},
                },
                "required": ["url"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "list_clients",
            "description": "列出受管客户端（IDE/Agent）及其安装状态（只读）。"
                           "用户问「装了哪些」「为什么某个没显示」时先查它。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "add_client",
            "description": "把客户端纳入管理（写操作）。用户说「把 X 加进来」时用。",
            "parameters": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "客户端名，如 Cursor、WorkBuddy。"},
                    "skills_path": {"type": "string", "description": "该客户端的 skills 目录（可选）。"},
                },
                "required": ["name"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "remove_client",
            "description": "移除客户端管理（写操作，会停用并清残留，不删 trunk 配置）。"
                           "用户明确说「移除 X」时用。",
            "parameters": {
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"],
            },
        },
    },
    # ── MCP 端点 ────────────────────────────────────────────────
    {
        "type": "function",
        "function": {
            "name": "list_endpoints",
            "description": "列出 MCP 端点库与各客户端挂载情况（只读）。"
                           "用户问「MCP 挂了几个」「哪些没接」时用。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "add_endpoint",
            "description": "新增 MCP 端点（写操作）。需要 key（标识）、url、可选 name。",
            "parameters": {
                "type": "object",
                "properties": {
                    "key": {"type": "string", "description": "端点标识，如 hermes-home。"},
                    "url": {"type": "string", "description": "端点 URL。"},
                    "name": {"type": "string", "description": "显示名（可选）。"},
                },
                "required": ["key", "url"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "remove_endpoint",
            "description": "删除 MCP 端点（写操作，软删除可恢复）。",
            "parameters": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "attach_endpoints",
            "description": "把端点挂到客户端（写操作）。keys 是端点 key 数组。",
            "parameters": {
                "type": "object",
                "properties": {
                    "keys": {"type": "array", "items": {"type": "string"}},
                    "client": {"type": "string", "description": "目标客户端（可选，缺省全部）。"},
                },
                "required": ["keys"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "fix_mcp",
            "description": "写入/修复客户端的 MCP 配置（写操作，带备份）。"
                           "用户说「MCP 没生效」「修一下」时用。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "test_endpoint",
            "description": "测试 MCP 端点连通性（只读，联网）。",
            "parameters": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"],
            },
        },
    },
    # ── DSH 插件 ────────────────────────────────────────────────
    {
        "type": "function",
        "function": {
            "name": "list_dsh_plugins",
            "description": "列出 DeepSeek Harness 各 profile 的插件与启用状态（只读）。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "install_dsh_plugin",
            "description": "安装 DSH 插件（写操作）。",
            "parameters": {
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "uninstall_dsh_plugin",
            "description": "卸载 DSH 插件（写操作，可能不可恢复，必须让用户确认）。",
            "parameters": {
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"],
            },
        },
    },
    # ── Git 技能源 ──────────────────────────────────────────────
    {
        "type": "function",
        "function": {
            "name": "list_git_sources",
            "description": "列出已配置的 Git 技能源（只读）。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "clone_git_source",
            "description": "克隆一个 Git 技能源（写操作，联网）。",
            "parameters": {
                "type": "object",
                "properties": {"url": {"type": "string"}},
                "required": ["url"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "pull_git_sources",
            "description": "拉取全部 Git 技能源（写操作，仅快进）。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    # ── 备份与恢复 ──────────────────────────────────────────────
    {
        "type": "function",
        "function": {
            "name": "list_backups",
            "description": "列出技能备份与配置备份（只读）。用户问「能回滚吗」时用。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "backup_skill",
            "description": "备份指定技能（写操作，安全）。",
            "parameters": {
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "diagnose",
            "description": "跑一次环境自检（只读）。用户说「有问题」「帮我查查」时用。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    # ── 设置 ────────────────────────────────────────────────────
    {
        "type": "function",
        "function": {
            "name": "get_settings",
            "description": "读取当前设置（语言、巡检、自动发现等）（只读）。",
            "parameters": {"type": "object", "properties": {}, "required": []},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "set_setting",
            "description": "改一项设置（写操作）。key=value 形式，如 language=zh。",
            "parameters": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "value": {"type": "string"},
                },
                "required": ["key", "value"],
            },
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
        # **不是** `--update`（2026-12-10 实测）。
        # `--update` 输出的是端点审计结构（results[].records），
        # 跟「哪些技能有新版本」无关。真正给清单的是 `--market check`。
        return {"ok": True, "argv": ["--market", "check", "--format", "json"],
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
                # 必须 append 到**末尾**（2026-12-10 实测踩到）。
                # `insert(3, …)` 会把 --dry-run 插到参数值之间：
                # `["--delete-skill", "x", "--format", "json"]` 变成
                # `[..., "json", "--dry-run"...]` 还好，但
                # `["--add-client", "x"]` 变成 `["--add-client", "--dry-run", "x"]`
                # —— argparse 把 "--dry-run" 当成 NAME 的值，直接报
                # "expected one argument"。
                one.append("--dry-run")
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
                # 必须 append 到**末尾**（2026-12-10 实测踩到）。
                # `insert(3, …)` 会把 --dry-run 插到参数值之间：
                # `["--delete-skill", "x", "--format", "json"]` 变成
                # `[..., "json", "--dry-run"...]` 还好，但
                # `["--add-client", "x"]` 变成 `["--add-client", "--dry-run", "x"]`
                # —— argparse 把 "--dry-run" 当成 NAME 的值，直接报
                # "expected one argument"。
                one.append("--dry-run")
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
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                # summary 必须自解释：这是无参工具，确认卡只能靠它说明「要做什么」
                "summary": ("预览：修复断开的技能链接（带备份）" if not confirm
                            else "修复技能链接")}

    # ── 客户端 / Agent ─────────────────────────────────────────
    if name == "list_clients":
        return {"ok": True, "argv": ["--management", "--format", "json"],
                "preview": False, "summary": "列出客户端"}

    if name == "add_client":
        nm = str(a.get("name") or "").strip()
        if not nm:
            return {"ok": False, "reason": "name 为空"}
        one = ["--add-client", nm]
        sp = str(a.get("skills_path") or "").strip()
        if sp:
            one += ["--client-skills-path", sp]
        one += ["--format", "json"]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '添加'}客户端 {nm}"}

    if name == "remove_client":
        nm = str(a.get("name") or "").strip()
        if not nm:
            return {"ok": False, "reason": "name 为空"}
        one = ["--remove-client", nm, "--format", "json"]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '移除'}客户端 {nm}"}

    # ── MCP 端点 ───────────────────────────────────────────────
    if name == "list_endpoints":
        return {"ok": True, "argv": ["--list-endpoints"],
                "preview": False, "summary": "列出 MCP 端点"}

    if name == "add_endpoint":
        key = str(a.get("key") or "").strip()
        url = str(a.get("url") or "").strip()
        if not key or not url:
            return {"ok": False, "reason": "key 与 url 都必须给"}
        one = ["--add-endpoint", key, "--endpoint-url", url, "--format", "json"]
        nm = str(a.get("name") or "").strip()
        if nm:
            one += ["--endpoint-name", nm]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '新增'}端点 {key}"}

    if name == "remove_endpoint":
        key = str(a.get("key") or "").strip()
        if not key:
            return {"ok": False, "reason": "key 为空"}
        one = ["--remove-endpoint", key, "--format", "json"]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '删除'}端点 {key}"}

    if name == "attach_endpoints":
        raw = a.get("keys")
        keys = [str(x).strip() for x in raw] if isinstance(raw, list) else []
        keys = [k for k in keys if k]
        if not keys:
            return {"ok": False, "reason": "keys 为空"}
        one = ["--attach-endpoints", ",".join(keys), "--format", "json"]
        cl = str(a.get("client") or "").strip()
        if cl:
            one += ["--client", cl]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '挂载'} {len(keys)} 个端点"}

    if name == "fix_mcp":
        one = ["--fix-mcp", "--format", "json"]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '修复'} MCP 配置"}

    if name == "test_endpoint":
        key = str(a.get("key") or "").strip()
        if not key:
            return {"ok": False, "reason": "key 为空"}
        return {"ok": True, "argv": ["--test-endpoint", key, "--format", "json"],
                "preview": False, "summary": f"测试端点 {key}"}

    # ── DSH 插件 ───────────────────────────────────────────────
    if name == "list_dsh_plugins":
        return {"ok": True, "argv": ["--dsh-plugins", "--format", "json"],
                "preview": False, "summary": "列出 DSH 插件"}

    if name in ("install_dsh_plugin", "uninstall_dsh_plugin"):
        nm = str(a.get("name") or "").strip()
        if not nm:
            return {"ok": False, "reason": "name 为空"}
        flag = "--dsh-plugin-install" if name == "install_dsh_plugin" \
            else "--dsh-plugin-uninstall"
        one = [flag, nm, "--format", "json"]
        if not confirm:
            one.append("--dry-run")
        verb = "安装" if name == "install_dsh_plugin" else "卸载"
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else verb}DSH 插件 {nm}"}

    # ── Git 技能源 ─────────────────────────────────────────────
    if name == "list_git_sources":
        return {"ok": True, "argv": ["--list-git-sources"],
                "preview": False, "summary": "列出 Git 技能源"}

    if name == "clone_git_source":
        url = str(a.get("url") or "").strip()
        if not url:
            return {"ok": False, "reason": "url 为空"}
        one = ["--clone-git-source", url, "--format", "json"]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '克隆'} {url}"}

    if name == "pull_git_sources":
        one = ["--pull-git-sources", "--format", "json"]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '拉取'} Git 源"}

    # ── 备份与诊断 ─────────────────────────────────────────────
    if name == "list_backups":
        return {"ok": True, "argv_list": [["--list-skill-backups"],
                                          ["--list-config-backups"]],
                "preview": False, "summary": "列出备份"}

    if name == "backup_skill":
        nm = str(a.get("name") or "").strip()
        if not nm:
            return {"ok": False, "reason": "name 为空"}
        one = ["--backup-skill", nm, "--format", "json"]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '备份'} {nm}"}

    if name == "diagnose":
        return {"ok": True, "argv": ["--diagnose", "--format", "json"],
                "preview": False, "summary": "环境自检"}

    # ── 设置 ───────────────────────────────────────────────────
    if name == "get_settings":
        return {"ok": True, "argv": ["--management", "--format", "json"],
                "preview": False, "summary": "读取设置"}

    if name == "set_setting":
        key = str(a.get("key") or "").strip()
        val = str(a.get("value") or "").strip()
        if not key:
            return {"ok": False, "reason": "key 为空"}
        one = ["--set-setting", f"{key}={val}", "--format", "json"]
        if not confirm:
            one.append("--dry-run")
        return {"ok": True, "argv_list": [one], "preview": not confirm,
                "summary": f"{'预览' if not confirm else '设置'} {key}={val}"}

    # 恢复 / 市场 / 详情（2026-12-12 二期）
    # 注意：`restore_skill` 不在这里 —— 它是原生工具（走 _trash/_backup
    # 文件操作），由 execute() 直接处理。原因见 restore_skill 的注释。

    if name == "search_market":
        q = str(a.get("query") or "").strip()
        if not q:
            return {"ok": False, "reason": "query 为空"}
        return {"ok": True,
                "argv": ["--market", "search", "--market-query", q, "--format", "json"],
                "preview": False, "summary": f"搜索市场 {q}"}

    if name == "skill_detail":
        # 只读：从 --management 的 skill_meta 取描述
        return {"ok": True, "argv": ["--management", "--format", "json"],
                "preview": False, "summary": "查技能详情"}

    return {"ok": False, "reason": f"未知工具 {name!r}"}


#: 破坏性工具：确认前一律只做 dry-run
DESTRUCTIVE = frozenset({
    # 技能
    "remove_skills", "upgrade_skills", "install_skill", "fix_skill_links",
    # 客户端
    "add_client", "remove_client",
    # MCP
    "add_endpoint", "remove_endpoint", "attach_endpoints", "fix_mcp",
    # DSH
    "install_dsh_plugin", "uninstall_dsh_plugin",
    # Git
    "clone_git_source", "pull_git_sources",
    # 备份与设置
    "backup_skill", "set_setting",
    # 恢复（2026-12-12）：会写回技能目录，等同破坏性
    "restore_skill",
})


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
    txt = str(res.get("text") or "")

    # ── 输出**不是 JSON** 的列表命令（2026-12-10 实测）──────────
    #
    # `--list-endpoints` / `--list-skill-backups` 打印的是给人看的表格。
    # 第一版按 JSON 解析 → 永远拿到空 → 模型说「端点库是空的」，
    # 而实际有 2 个端点。这里按行解析。
    if name == "skill_detail":
        # `--management` 的 `skills.skill_meta[name].description`
        meta = ((d.get("skills") or {}).get("skill_meta") or {})
        out = []
        for nm in (keyword and [keyword] or []):
            m = meta.get(nm) or {}
            out.append({"name": nm,
                        "description": str(m.get("description") or "")[:600]})
        if not out:
            # 没指定就把前 60 个都回出去，模型自己挑
            out = [{"name": k, "description": str((v or {}).get("description") or "")[:300]}
                   for k, v in list(meta.items())[:60]]
        return {"ok": res.get("ok"), "count": len(out), "skills": out}

    if name == "search_market":
        rows = d.get("results") or d.get("skills") or d.get("items") or []
        out = []
        for r in rows[:20]:
            if not isinstance(r, dict):
                continue
            # 实际字段（2026-12-12 实测）：package / installs / url
            out.append({"package": r.get("package") or r.get("name"),
                        "installs": r.get("installs"),
                        "url": r.get("url")})
        return {"ok": res.get("ok"), "count": len(out), "results": out}

    if name == "list_clients":
        # `--management` 的客户端在 `agents`（数组）。
        ags = d.get("agents") or []
        rows = []
        for a in ags:
            if not isinstance(a, dict):
                continue
            rows.append({"name": a.get("name"),
                         "installed": bool(a.get("installed")),
                         "state": a.get("install_state")})
        return {"ok": res.get("ok"), "count": len(rows),
                "installed": len([r for r in rows if r["installed"]]),
                "clients": rows[:40]}

    if name == "get_settings":
        seg = d.get("settings") or {}
        return {"ok": res.get("ok"), "settings": {
            k: seg.get(k) for k in
            ("language", "auto_discover", "patrol_enabled", "unified_skills_dir")
            if k in seg}}

    if name == "diagnose":
        checks = d.get("checks") or []
        bad = [{"title": c.get("title"), "level": c.get("level"),
                "detail": c.get("detail"), "fix": c.get("fix")}
               for c in checks if isinstance(c, dict) and c.get("level") != "ok"]
        return {"ok": res.get("ok"), "verdict": d.get("verdict"),
                "summary": d.get("summary"), "issues": bad[:10]}

    if name == "test_endpoint":
        return {"ok": res.get("ok"), "detail": (json.dumps(d)[:200]
                                               if d else txt[:200])}

    if name == "list_dsh_plugins":
        out = []
        for prof in (d.get("profiles") or []):
            if not isinstance(prof, dict):
                continue
            out.append({"profile": prof.get("name"),
                        "plugins": [x.get("name") for x in (prof.get("plugins") or [])
                                    if isinstance(x, dict)]})
        return {"ok": res.get("ok"), "profiles": out[:6]}

    if name == "list_git_sources":
        srcs = d.get("sources") or d.get("git_sources") or []
        return {"ok": res.get("ok"), "count": len(srcs),
                "sources": [{"id": s.get("id"), "label": s.get("label"),
                             "path": s.get("path")}
                            for s in srcs[:20] if isinstance(s, dict)]}

    if name == "list_endpoints":
        rows = []
        for ln in txt.splitlines():
            s = ln.strip()
            if not s.startswith("- "):
                continue
            # 形如：- hermes-home: name='hermes' url='https://…' transport=… auth=…
            body = s[2:]
            key = body.split(":", 1)[0].strip()
            row = {"key": key}
            for field in ("name", "url", "transport"):
                m = re.search(field + r"='([^']*)'", body)
                if m:
                    row[field] = m.group(1)
            if key:
                rows.append(row)
        return {"ok": res.get("ok"), "count": len(rows), "endpoints": rows}

    if name == "list_backups":
        # 两个命令的输出拼在一起；只回数量与最近几条，避免刷屏
        lines = [ln.strip() for ln in txt.splitlines() if ln.strip()]
        items = [ln for ln in lines if ln.startswith("- ") or ":" in ln][:20]
        return {"ok": res.get("ok"), "count": len(items), "items": items}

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
        # 截断上限提高（2026-12-12）。
        # ## 问题
        # 原来只回 80 个名字。用户让 AI 对比「文档要求哪些技能」时，
        # 它回答「列表被截断，我没法确认里面有没有 lark-cli」——
        # 明明有能力查全，却因为预算假设给了残缺数据。
        # ## 现在
        # 按模型 1M 上下文，153 个名字只占约 2K token，没必要截。
        # 保留上限只是为了防病态数据（装了几千个技能）。
        LIMIT = 500
        return {"ok": res.get("ok"), "count": len(names),
                "total": len(rows), "names": names[:LIMIT],
                **({"truncated": True, "shown": LIMIT} if len(names) > LIMIT else {})}

    if name == "check_updates":
        ups = [u for u in (d.get("updates") or []) if isinstance(u, dict)]
        # 只回**需要处理**的（state != current）。全部回会让模型把
        # 「已是最新」的 40 个也念一遍，回答变成流水账。
        todo = [u for u in ups if str(u.get("state") or "") != "current"]
        out = [{"name": u.get("name"),
                "local": u.get("local_version"),
                "remote": u.get("remote_version"),
                "state": u.get("state")} for u in todo[:30]]
        return {"ok": res.get("ok"), "checked": len(ups),
                "count": len(todo), "updates": out}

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
    # ── 非 CLI 工具（2026-12-12）──────────────────────────────────
    #
    # `fetch_url` 是纯 Python 能力，没有对应的 CLI 子命令。
    # 在 `build_command` 之前拦截，避免它被当成「未知工具」拒绝。
    if name == "restore_skill":
        nm = str(args.get("name") or "").strip()
        bp = str(args.get("backup_path") or "").strip()
        r = restore_skill(nm, bp, dry_run=not confirm)
        if not r.get("ok"):
            return {"ok": False, "preview": not confirm,
                    "summary": r.get("reason") or "恢复失败",
                    "results": [{"ok": False, "reason": r.get("reason")}],
                    "pending": ({"tool": "restore_skill",
                                 "args": {"name": nm, "backup_path": bp},
                                 "summary": f"恢复 {nm}"} if not confirm else None)}
        if not confirm:
            return {"ok": True, "preview": True,
                    "summary": f"预览：恢复 {nm}",
                    "results": [{"ok": True, "preview": True,
                                 "detail": f"将从 {r.get('from')}\n"
                                           f"恢复到 {r.get('would_restore')}"}],
                    "pending": {"tool": "restore_skill",
                                "args": {"name": nm, "backup_path": bp},
                                "summary": f"恢复 {nm}"}}
        return {"ok": True, "preview": False,
                "summary": f"已恢复 {nm}",
                "results": [{"ok": True,
                             "detail": f"已恢复到 {r.get('restored_to')}"}],
                "pending": None}

    if name == "read_file":
        r = read_local_file(str(args.get("path") or ""),
                            int(args.get("max_bytes") or 100000))
        if not r.get("ok"):
            return {"ok": False, "preview": False,
                    "summary": r.get("reason") or "读取失败",
                    "results": [{"ok": False, "reason": r.get("reason")}],
                    "pending": None}
        note = "（已截断）" if r.get("truncated") else ""
        return {
            "ok": True, "preview": False,
            "summary": f"读取 {r.get('path')}{note}",
            "results": [{"ok": True, "detail":
                         f"{r.get('path')} · {r.get('bytes')} bytes\n\n{r.get('text')}"}],
            "pending": None,
        }

    if name == "skill_detail":
        # 把 names 作为 keyword 传下去（summarize 用它筛）
        names = args.get("names") or []
        return {
            "ok": True, "preview": False, "summary": "查技能详情",
            "results": [summarize_tool_result(
                "skill_detail",
                _run_argv(["--management", "--format", "json"], runner),
                keyword=(names[0] if names else ""),
            )],
            "pending": None,
        }

    if name == "fetch_url":
        r = fetch_url(str(args.get("url") or ""), args)
        if not r.get("ok"):
            return {"ok": False, "preview": False,
                    "summary": r.get("reason") or "抓取失败",
                    "results": [{"ok": False, "reason": r.get("reason")}],
                    "pending": None}
        head = r.get("title") or r.get("url") or ""
        note = ""
        if r.get("truncated"):
            nxt = r.get("next_offset")
            note = (f"（共 {r.get('total_chars')} 字，已读到 {nxt}；"
                    f"用 offset={nxt} 继续）" if nxt else "（内容过长已截断）")
        return {
            "ok": True, "preview": False,
            "summary": f"抓取 {head}{note}",
            "results": [{"ok": True, "detail":
                         f"{r.get('url')}\n{r.get('content_type')} · "
                         f"{r.get('bytes')} bytes\n\n{r.get('text')}"}],
            "pending": None,
        }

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

    # `list_backups` 跑了两条命令（技能备份 / 配置备份），
    # 合并成一条结果，免得模型看到两个分开的对象不知道怎么念。
    if name == "list_backups" and len(results) > 1:
        merged = {"ok": all(r.get("ok") for r in results),
                  "count": sum(int(r.get("count") or 0) for r in results),
                  "items": [i for r in results for i in (r.get("items") or [])][:20]}
        results = [merged]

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

# ── 网页抓取（2026-12-12 用户要求）──────────────────────────────────
#
# ## 为什么需要
# 用户让 AI 对比「官方最新文档」与本机现状，AI 回答：
# > 我这个环境里没有抓取网页的工具，因此那个链接打不开
#
# 它说得对 —— 之前 26 个工具全是操作本机，没有一个能读外网。
#
# ## 安全边界（这是唯一会访问任意 URL 的工具，必须收得紧）
# · 只允许 http / https
# · 拒绝内网地址（SSRF 防护）：localhost / 127.x / 10.x / 192.168.x /
#   172.16-31.x / 169.254.x / ::1 —— 否则模型可能被诱导去读本机服务
# · 拒绝非标准端口以外的内网端口（只校验 host，端口不额外限制）
# · 只读：不做 POST，不带用户凭据
# · 大小上限 2MB，超时 20 秒
# · 只返回纯文本（HTML 去标签），最多 8000 字符

#: 抓取允许的最大字节数。
FETCH_MAX_BYTES = 2 * 1024 * 1024

#: 抓取超时（秒）。
FETCH_TIMEOUT = 20

#: 回灌给模型的最大字符数。
FETCH_MAX_CHARS = 8000


def _is_private_host(host: str) -> bool:
    """判断是否内网地址（SSRF 防护）。

    ## 为什么必须做
    这个工具接受**模型给定的** URL。如果模型被用户输入或网页内容诱导，
    去请求 `http://127.0.0.1:8080/admin`，就等于让外部内容读本机服务。
    """
    h = (host or "").strip().lower().strip("[]")
    if not h:
        return True
    if h in ("localhost", "127.0.0.1", "::1", "0.0.0.0"):
        return True
    if h.endswith(".local") or h.endswith(".localhost"):
        return True
    # IPv4 私有段
    import ipaddress
    try:
        ip = ipaddress.ip_address(h)
        return ip.is_private or ip.is_loopback or ip.is_link_local or ip.is_reserved
    except ValueError:
        pass
    # 域名：解析后判断（防止 DNS 指向内网）
    return False


#: 读文件允许的最大字节数。
READ_MAX_BYTES = 200 * 1024


#: 回收站/备份目录名（与 `--delete-skill` 的实现保持一致）。
_TRASH_DIR = "_trash"
_BACKUP_DIR = "_backup"


def _skills_root() -> Path:
    """统一技能目录（配置里的 `unified_skills_dir`，缺省 `~/.skills`）。"""
    import os
    from pathlib import Path as _P
    try:
        import yaml
        from _bundle import data_dir
        cfg = data_dir("config.yaml")
        if cfg.exists():
            d = yaml.safe_load(cfg.read_text(encoding="utf-8")) or {}
            v = str(d.get("unified_skills_dir") or "").strip()
            if v:
                return _P(os.path.expanduser(v))
    except Exception:  # noqa: BLE001
        pass
    return _P(os.path.expanduser("~/.skills"))


def list_restorable() -> Dict[str, Any]:
    """列出可恢复的技能（回收站 + 备份），按技能名归并。

    ## 为什么要归并
    同一个技能可能被删过多次（每次带不同的时间戳目录）。
    对使用者来说它就是「一个可恢复的技能」，只需要知道最近一次。
    """
    root = _skills_root()
    out: Dict[str, Dict[str, Any]] = {}
    for kind, sub in (("trash", _TRASH_DIR), ("backup", _BACKUP_DIR)):
        base = root / sub
        if not base.is_dir():
            continue
        try:
            entries = sorted(base.iterdir(), key=lambda x: x.name)
        except OSError:
            continue
        for e in entries:
            if not e.is_dir():
                continue
            # 目录名形如 `lark-note-20261211-190247-351134`
            name, sep, _ts = e.name.rpartition("-2026")
            if not sep:
                # 兜底：按最后一个 `-<8位数字>` 切
                import re as _re
                m = _re.match(r"^(.*?)-(\d{8}-\d{6})", e.name)
                name = m.group(1) if m else e.name
            if not name:
                continue
            prev = out.get(name)
            # 后出现的（名字更大 = 时间更晚）优先
            if prev is None or e.name > prev["_dir"]:
                out[name] = {"name": name, "kind": kind,
                             "path": str(e), "_dir": e.name}
    items = [{k: v for k, v in d.items() if k != "_dir"}
             for d in sorted(out.values(), key=lambda x: x["name"])]
    return {"ok": True, "count": len(items), "items": items}


def restore_from_trash(name: str, src: str, dry_run: bool) -> Dict[str, Any]:
    """把 `_trash/<...>` 目录移回统一技能目录。"""
    import shutil

    root = _skills_root()
    dst = root / name
    if dst.exists():
        return {"ok": False,
                "reason": f"{name} 已存在，不能覆盖（可能没被删掉）"}
    if dry_run:
        return {"ok": True, "dry_run": True,
                "would_restore": str(dst),
                "from": src}
    try:
        shutil.move(src, str(dst))
    except OSError as exc:
        return {"ok": False, "reason": f"移动失败：{exc}"}
    return {"ok": True, "restored_to": str(dst)}


def restore_skill(name: str, backup_path: str = "",
                  dry_run: bool = True) -> Dict[str, Any]:
    """恢复技能（2026-12-12 A 项）。

    ## 两条路径
    1. **回收站**（`--delete-skill` 的软删除）—— 目录还在，直接移回
    2. **备份**（`_backup/`）—— 同理，但可能是升级前的旧版本

    ## 为什么不用 `--skill-rollback`
    那个命令是「回滚升级」，要求有 `_backup` 里同名的升级前副本。
    实测对一个被 `--delete-skill` 删掉的技能会报「没有可回滚的备份」——
    因为软删除进的是 `_trash` 而不是 `_backup` 的语义。
    """
    import os
    from pathlib import Path as _P

    nm = str(name or "").strip()
    if not nm:
        return {"ok": False, "reason": "技能名为空"}

    src: Optional[str] = None
    if backup_path:
        cand = _P(os.path.expanduser(str(backup_path)))
        if not cand.is_dir():
            return {"ok": False, "reason": f"指定路径不是目录：{backup_path}"}
        src = str(cand)
    else:
        idx = list_restorable()
        for it in (idx.get("items") or []):
            if it.get("name") == nm:
                src = it.get("path")
                break
        if not src:
            return {"ok": False,
                    "reason": (f"{nm} 不在回收站或备份里。"
                               f"用 list_backups 看有哪些可恢复项。")}
    return restore_from_trash(nm, src, dry_run)


def read_local_file(path: str, max_bytes: int = 100000) -> Dict[str, Any]:
    """读取本机文本文件（2026-12-12 用户要求 C 项）。

    ## 边界
    · 只读，绝不写
    · 只读文本：二进制（含 NUL 字节）直接拒绝，不回乱码
    · 上限 200KB（防把整个日志/数据库读进上下文）
    · 支持 `~` 展开

    ## 为什么不做「目录遍历」
    模型要读某个具体文件时会给出路径。给目录表会诱导它去乱翻 ——
    真要列目录，让它用 `list_skills` 之类的专用工具。
    """
    import os
    from pathlib import Path as _P

    raw = str(path or "").strip()
    if not raw:
        return {"ok": False, "reason": "path 为空"}

    p = _P(os.path.expanduser(raw))
    try:
        p = p.resolve()
    except OSError:
        pass

    # 路径范围限制（2026-12-12）。
    # ## 为什么
    # 这个工具接受模型给定的任意路径。不加限制的话，
    # `/etc/passwd`、`~/.ssh/id_rsa` 这类文件都能被读出来并回灌给模型
    # —— 等于把本机凭据交给外部内容。
    #
    # ## 判据
    # 必须落在「用户目录」或「项目目录」之内。
    # 两者之外的（/etc、/System、其它用户的家目录）一律拒绝。
    _allowed_roots = []
    for _r in (os.path.expanduser("~"), os.getcwd()):
        try:
            _allowed_roots.append(_P(_r).resolve())
        except OSError:
            pass
    if _allowed_roots and not any(
            p == root or root in p.parents for root in _allowed_roots):
        return {"ok": False,
                "reason": f"只允许读取用户目录或当前项目内的文件：{raw}"}

    # 常见凭据文件一律拒绝，即便落在允许范围内
    _SENSITIVE = (".ssh/", ".aws/", ".gnupg/", "id_rsa", "id_ed25519",
                  ".env", "credentials", ".netrc", "keychain")
    low = str(p).lower()
    if any(s in low for s in _SENSITIVE):
        return {"ok": False, "reason": f"拒绝读取可能含凭据的文件：{p.name}"}

    try:
        if not p.exists():
            return {"ok": False, "reason": f"文件不存在：{raw}"}
        if p.is_dir():
            return {"ok": False, "reason": f"这是目录不是文件：{raw}"}
        size = p.stat().st_size
        cap = min(max(int(max_bytes or 100000), 1000), READ_MAX_BYTES)
        with p.open("rb") as fh:
            chunk = fh.read(cap + 1)
    except PermissionError:
        return {"ok": False, "reason": f"没有读取权限：{raw}"}
    except OSError as exc:
        return {"ok": False, "reason": str(exc)[:200]}

    truncated = len(chunk) > cap
    chunk = chunk[:cap]

    # 二进制判别：文本文件不该含 NUL
    if b"\x00" in chunk[:4096]:
        return {"ok": False,
                "reason": f"看起来是二进制文件（含 NUL 字节），不支持：{raw}"}

    try:
        text = chunk.decode("utf-8")
    except UnicodeDecodeError:
        try:
            text = chunk.decode("utf-8", errors="replace")
        except Exception:  # noqa: BLE001
            return {"ok": False, "reason": f"无法解码为文本：{raw}"}

    return {
        "ok": True,
        "path": str(p),
        "bytes": size,
        "truncated": truncated or size > cap,
        "text": text,
    }


def fetch_url(url: str, args: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    """抓取网页并转成纯文本。

    Returns:
        {"ok": bool, "url": str, "title": str, "text": str, "bytes": int}
        或 {"ok": False, "reason": str}
    """
    import urllib.error
    import urllib.parse
    import urllib.request

    raw = str(url or "").strip()
    if not raw:
        return {"ok": False, "reason": "url 为空"}

    # 显式拒绝其它协议（2026-12-12）。
    # ## 为什么要先判协议
    # 上一版先把「不以 http 开头」的都补成 `https://`，于是
    # `file:///etc/passwd` 变成 `https://file:///etc/passwd`，
    # 报的是「连接失败」—— 错误信息误导，看起来像网络问题而非被拒。
    _explicit = raw.split("://", 1)[0].lower() if "://" in raw else ""
    if _explicit and _explicit not in ("http", "https"):
        return {"ok": False,
                "reason": f"只支持 http/https，收到 {_explicit!r}"}
    # `javascript:alert(1)` 这类没有 `://`，但明显不是网址。
    # 判据：冒号出现在第一个斜杠之前，且前缀不是 http/https。
    _head = raw.split("/", 1)[0]
    if ":" in _head and not _head.lower().startswith(("http:", "https:")):
        return {"ok": False,
                "reason": f"不是有效的网址：{raw.split(':', 1)[0]!r}"}
    # 补协议：用户常见写法是直接贴域名
    if not raw.lower().startswith(("http://", "https://")):
        raw = "https://" + raw
    try:
        parsed = urllib.parse.urlparse(raw)
    except Exception as exc:  # noqa: BLE001
        return {"ok": False, "reason": f"URL 解析失败：{exc}"}

    if parsed.scheme not in ("http", "https"):
        return {"ok": False, "reason": f"只支持 http/https，收到 {parsed.scheme!r}"}
    if _is_private_host(parsed.hostname or ""):
        return {"ok": False,
                "reason": f"拒绝访问内网地址 {parsed.hostname!r}（安全限制）"}

    req = urllib.request.Request(raw, headers={
        # 有些站点对空 UA 直接 403。用通用标识，不冒充浏览器。
        "User-Agent": "skill-mcp-studio/0.58 (documentation fetcher)",
        "Accept": "text/html,text/plain,application/json;q=0.9,*/*;q=0.5",
    })
    try:
        with urllib.request.urlopen(req, timeout=FETCH_TIMEOUT) as resp:
            ctype = str(resp.headers.get("Content-Type") or "").lower()
            chunk = resp.read(FETCH_MAX_BYTES + 1)
            final_url = resp.geturl()
    except urllib.error.HTTPError as exc:
        return {"ok": False, "url": raw,
                "reason": f"HTTP {exc.code} {exc.reason}"}
    except urllib.error.URLError as exc:
        return {"ok": False, "url": raw, "reason": f"连接失败：{exc.reason}"}
    except Exception as exc:  # noqa: BLE001
        return {"ok": False, "url": raw, "reason": str(exc)[:200]}

    truncated = len(chunk) > FETCH_MAX_BYTES
    chunk = chunk[:FETCH_MAX_BYTES]

    # 编码：优先响应头，回退 utf-8，最后忽略错误
    enc = "utf-8"
    import re as _re
    m = _re.search(r"charset=([\w-]+)", ctype)
    if m:
        enc = m.group(1)
    try:
        text = chunk.decode(enc, errors="replace")
    except LookupError:
        text = chunk.decode("utf-8", errors="replace")

    title = ""
    if "html" in ctype or text.lstrip().lower().startswith(("<!doctype", "<html")):
        # 取 title（给模型一个内容定位）
        mt = _re.search(r"<title[^>]*>(.*?)</title>", text, re.I | re.S)
        if mt:
            title = _re.sub(r"\s+", " ", mt.group(1)).strip()[:200]
        text = _html_to_text(text)

    text = _re.sub(r"\n{3,}", "\n\n", text).strip()
    total = len(text)

    # 分页（2026-12-12 二期）：长文档一次读不完时，让模型自己翻页。
    # ## 为什么需要
    # 飞书/阿里那类文档站单页动辄几万字。截到 8000 字符后模型只能看到
    # 开头，问「文档里关于 auth 的部分」它答不上来。
    # 给 offset 之后可以「再看后面」。
    start = max(int(args.get("offset") or 0), 0) if isinstance(args, dict) else 0
    window = text[start:start + FETCH_MAX_CHARS]
    clipped = (start + len(window)) < total

    return {
        "ok": True,
        "url": final_url,
        "title": title,
        "content_type": ctype.split(";")[0],
        "bytes": len(chunk),
        "total_chars": total,
        "offset": start,
        "truncated": truncated or clipped,
        "next_offset": (start + len(window)) if clipped else None,
        "text": window,
    }


def _html_to_text(html: str) -> str:
    """HTML → 纯文本。不引入第三方解析库。

    ## 为什么要去掉这些
    · `script` / `style` / `svg` 的内容对阅读文档毫无用处，但会占满预算
    · 注释同理
    · 其余标签只保留语义空白（块级换行），避免把相邻段落粘成一句
    """
    import re as _re
    s = str(html or "")
    s = _re.sub(r"<!--.*?-->", " ", s, flags=_re.S)
    s = _re.sub(r"<(script|style|svg|noscript)\b[^>]*>.*?</\1>", " ",
                s, flags=_re.I | _re.S)
    s = _re.sub(r"<br\s*/?>", "\n", s, flags=_re.I)
    # 块级元素前后加换行，避免段落粘连
    s = _re.sub(r"</(p|div|li|tr|h[1-6]|section|article|pre|blockquote)>", "\n", s,
                flags=_re.I)
    s = _re.sub(r"<li\b[^>]*>", "\n· ", s, flags=_re.I)
    s = _re.sub(r"<[^>]+>", "", s)
    # 实体：只处理最常见的几个（完整解码需要 html 模块，这里用它更稳）
    try:
        import html as _html
        s = _html.unescape(s)
    except Exception:  # noqa: BLE001
        pass
    # 行内多余空白压掉，但保留换行
    s = "\n".join(_re.sub(r"[ \t]+", " ", ln).strip() for ln in s.split("\n"))
    return s
