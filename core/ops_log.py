"""后台操作日志（落盘，用于排查 GUI 写操作链路）。

把每次修复/清理/删除等写操作的关键决策点追加到操作日志，
JSON 每行一条，带时间戳。源码模式落在 ``data/operations.log``；打包后落在
用户数据目录 ``~/.local/share/skill-mcp-studio/operations.log``，不能写进已签名的
App 包体。写失败静默：日志是排查辅助，绝不允许它阻断主流程。

用法::

    from ops_log import ops_log
    ops_log("fix_mcp_begin", client="VS Code", normalized="vscode", dry_run=True)
"""

import json
import os
import time
from typing import Any, Dict, Optional


def _log_path() -> str:
    """返回操作日志路径。

    打包后的 onedir CLI 位于已签名的 App 包内，直接用 ``__file__`` 推导会把
    ``data/operations.log`` 写进包体，随后破坏 ``codesign`` 校验。统一走
    ``_bundle.data_dir``：源码模式仍是仓库 ``data/``，打包模式落到用户目录。
    """
    from _bundle import data_dir

    return str(data_dir("operations.log"))


def ops_log(event: str, **fields: Any) -> Optional[str]:
    """追加一条操作日志，返回落盘路径（失败时返回 None，不抛异常）。

    ``event`` 以 ``evt`` 字段落盘。**这一条曾漏写过**（2026-11-29 补测发现）：
    函数收下 ``event`` 却从未写进 JSON，于是 2MB 的真实日志里每行只有
    ``{"wanted": ..., "total": ...}``，无法区分 ``fix_mcp_end`` 与
    ``fix_skills_match`` —— 日志失去排查价值。现固定写入 ``evt``，
    并放在字段最前，便于肉眼扫读与按事件过滤。
    """
    try:
        path = _log_path()
        directory = os.path.dirname(path)
        os.makedirs(directory, exist_ok=True)
        fields = {key: value for key, value in fields.items() if value is not None}
        record: Dict[str, Any] = {"evt": event}
        record.update(fields)
        record["t"] = record.pop("t", None) or time.strftime("%Y-%m-%d %H:%M:%S")
        with open(path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(record, ensure_ascii=False, default=str) + "\n")
        return path
    except Exception:
        return None


def format_record(fields: Dict[str, Any]) -> str:
    """把字段渲染成 CLI stderr 友好的一行，供前端「查看详情」展示。"""
    return " ".join(f"{k}={v}" for k, v in fields.items())
