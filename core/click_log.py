"""界面交互埋点（只落本地，不上报任何地方）。

## 记录什么

前端的每一次交互事件：

| 类型 | 说明 |
|---|---|
| `click` | 点击（含被点的元素、动作名、所在页面） |
| `input` | 输入（**只记长度与字符类别，不记内容**） |
| `scroll` | 滚动（节流后记，含容器与位置） |
| `hover` | 悬停（节流后记，只记进入一次） |
| `nav` | 页面切换 |
| `error` | 前端未捕获异常 |

## 为什么不记输入内容

搜索词、仓库地址、技能名里可能含本机路径、私有仓库名甚至 token。
埋点的用途是「分析哪里用得卡」，不是「看用户输入了什么」。
所以 `input` 事件只记 `len` 与 `has_path_like`（是否像路径），
**不记原文**。

## 数据落点

操作日志，JSONL，每行一条。源码模式落在 `data/click_events.log`，打包后落在
用户数据目录，不能写进已签名的 App 包体。与 `operations.log`（业务写操作）
分开：那份是审计用的，这份是体验分析用的，混在一起两边都难查。

## 为什么不自动上报

`src-tauri/tauri.conf.json` 的 CSP 是 `connect-src 'none'` —— 这是刻意的
安全边界（webview 不直连任何外部域名）。埋点若想上报就必须放宽它，
本模块刻意不提供上报能力：数据只进本地文件，用户可自行取用。

## 容量控制

交互事件量级远大于业务日志（滚动+悬停每秒数十条）。因此：

* 前端**批量**上报（默认 2 秒一批），不是每条一次 IPC
* 滚动/悬停在前端**节流**（滚动 200ms、悬停仅进入时记一次）
* 单文件超过 `_MAX_BYTES` 时轮转一份 `.1`，只保留两份
"""

from __future__ import annotations

import json
import os
import time
from typing import Any, Dict, List, Optional

#: 单文件上限。交互日志比业务日志大得多，但也不该无限增长。
_MAX_BYTES = 16 * 1024 * 1024

#: 允许的事件类型。白名单而非黑名单：前端写错一个 type 不该污染日志。
ALLOWED_KINDS = frozenset({"click", "input", "scroll", "hover", "nav", "error"})

#: 单条记录里允许出现的字段。任何未列出的字段都会被丢弃 ——
#: 这是防止「前端把整个 DOM 内容塞进来」的最后一道闸。
_ALLOWED_FIELDS = frozenset({
    "kind", "action", "page", "tag", "id", "cls", "text",
    "x", "y", "ms", "dur", "target", "value_len", "has_path_like",
    "scroll_top", "scroll_pct", "msg", "ok",
})


def _log_path() -> str:
    """返回交互日志路径，避免打包后写入已签名的 App 包体。"""
    from _bundle import data_dir

    return str(data_dir("click_events.log"))


def _rotate_if_needed(path: str) -> None:
    """超过上限就轮转一次（只保留 .1，避免无限堆积）。"""
    try:
        if not os.path.isfile(path):
            return
        if os.path.getsize(path) < _MAX_BYTES:
            return
        backup = path + ".1"
        if os.path.exists(backup):
            os.remove(backup)
        os.replace(path, backup)
    except OSError:
        pass


def _clean(item: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    """白名单过滤一条记录。kind 非法或整条无有效字段时返回 None。"""
    kind = str(item.get("kind") or "").strip()
    if kind not in ALLOWED_KINDS:
        return None
    out: Dict[str, Any] = {"kind": kind}
    for key in _ALLOWED_FIELDS:
        if key == "kind" or key not in item:
            continue
        value = item[key]
        if value is None:
            continue
        # 只收标量：杜绝把对象/数组塞进日志
        if isinstance(value, (str, int, float, bool)):
            if isinstance(value, str):
                value = value[:200]
            out[key] = value
    return out


def append_events(events: List[Dict[str, Any]]) -> Optional[str]:
    """批量追加交互事件，返回落盘路径（失败返回 None，不抛异常）。

    ## 为什么批量

    滚动 + 悬停事件每秒可达数十条。前端若逐条走 IPC，光是通道开销就会
    拖慢界面 —— 而埋点**绝不允许影响被测对象本身的表现**。前端攒够
    `_FLUSH_MS` 或条数后一次送来，这里一次写完。

    ## 为什么失败静默

    埋点是观测工具，不是业务功能。磁盘满、权限不足时它必须安静地放弃，
    而不是把用户的点击变成错误弹窗。
    """
    if not events:
        return None
    try:
        path = _log_path()
        cleaned = [c for c in (_clean(e) for e in events if isinstance(e, dict)) if c]
        if not cleaned:
            return None
        os.makedirs(os.path.dirname(path), exist_ok=True)
        _rotate_if_needed(path)
        stamp = time.strftime("%Y-%m-%d %H:%M:%S")
        with open(path, "a", encoding="utf-8") as handle:
            for record in cleaned:
                record["t"] = stamp
                handle.write(json.dumps(record, ensure_ascii=False, default=str) + "\n")
        return path
    except OSError:
        return None


def summarize(*, limit: int = 5000) -> Dict[str, Any]:
    """汇总最近 `limit` 条交互日志（供 GUI / CLI 查看，只读）。

    返回计数与最常用的动作，不返回明细原文 —— 明细里可能有界面文本，
    汇总视图不需要它们。
    """
    path = _log_path()
    if not os.path.isfile(path):
        return {"total": 0, "kinds": {}, "actions": [], "pages": {}}

    kinds: Dict[str, int] = {}
    actions: Dict[str, int] = {}
    pages: Dict[str, int] = {}
    total = 0
    try:
        with open(path, "r", encoding="utf-8") as handle:
            lines = handle.readlines()[-limit:]
    except OSError:
        return {"total": 0, "kinds": {}, "actions": [], "pages": {}}

    for line in lines:
        try:
            rec = json.loads(line)
        except ValueError:
            continue
        if not isinstance(rec, dict):
            continue
        total += 1
        k = str(rec.get("kind") or "")
        if k:
            kinds[k] = kinds.get(k, 0) + 1
        a = str(rec.get("action") or "")
        if a:
            actions[a] = actions.get(a, 0) + 1
        p = str(rec.get("page") or "")
        if p:
            pages[p] = pages.get(p, 0) + 1

    # 响应耗时统计（2026-12-04）：用户反馈「点了要等很久」，
    # 汇总必须直接给「哪些动作慢」，否则还得手工翻日志。
    slow: list = []
    durs: list = []
    for line in lines:
        try:
            rec = json.loads(line)
        except ValueError:
            continue
        if not isinstance(rec, dict) or rec.get("kind") != "click":
            continue
        dur = rec.get("dur")
        if isinstance(dur, (int, float)):
            durs.append({"action": str(rec.get("action") or rec.get("id") or rec.get("text") or "?"),
                         "dur": int(dur), "page": str(rec.get("page") or "")})
    durs.sort(key=lambda x: -x["dur"])
    slow = durs[:10]

    top = sorted(actions.items(), key=lambda kv: -kv[1])[:20]
    return {
        "total": total,
        "kinds": kinds,
        "actions": [{"action": a, "count": n} for a, n in top],
        "pages": pages,
        "slowest": slow,
        "slow_count": sum(1 for d in durs if d["dur"] >= 300),
        "click_count": len(durs),
        "path": path,
        "size_mb": round(os.path.getsize(path) / 1024 / 1024, 2) if os.path.isfile(path) else 0,
    }
