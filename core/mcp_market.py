"""MCP 服务市场：对接官方 MCP Registry，把服务转成可安装的端点条目。

## 数据源

`https://registry.modelcontextprotocol.io/v0/servers` —— MCP 官方 registry。

返回结构：

```json
{
  "servers": [{
    "server": {
      "name": "io.github.owner/server",
      "description": "这个服务干什么",
      "version": "1.0.0",
      "title": "人类可读标题",
      "websiteUrl": "https://...",
      "packages": [{ "registryType": "npm", "identifier": "xxx-mcp",
                     "runtimeHint": "npx", "transport": {"type": "stdio"},
                     "environmentVariables": [...] }],
      "remotes": [{ "type": "streamable-http", "url": "https://..." }]
    },
    "_meta": { "io.modelcontextprotocol.registry/official": {...} }
  }],
  "metadata": { "nextCursor": "...", "count": 1 }
}
```

## 两种接入形态

| 形态 | 字段 | 落成本工具里的什么 |
|---|---|---|
| **远程** | `remotes[].url` | 一条 HTTP 端点（`--add-endpoint`） |
| **本地包** | `packages[]` | 一条 stdio 端点（`command` + `args`） |

本模块把两者都归一成端点记录，`transport` 分别为 `streamable-http` / `stdio`。

## 为什么必须缓存分页

registry 是**分页**的，实测 12 页 × 100 条仍未取完。每次打开市场都全量翻页
既慢又浪费配额。因此：

- 首次抓取只取前 `_MAX_PAGES` 页（默认 8 → 800 条），足以支撑「排行 + 搜索」
- 结果缓存 `data/mcp_market_index.json`，12 小时有效
- 关键词搜索在**本地缓存**上做（registry 也支持 `?search=`，但那样每次都要联网）

这条设计取舍与 `dsh_market` 的「全量目录一次拉」不同：那边目录是单个
tar 包（几百 KB 一次下完），这边是分页 API。
"""

from __future__ import annotations

import json
import os
import time
import urllib.error
import urllib.request
from typing import Any, Dict, List, Optional

REGISTRY_BASE = "https://registry.modelcontextprotocol.io/v0/servers"
_UA = "skill-mcp-studio"
_TIMEOUT = 25.0

#: 每次抓取的页数上限。800 条足以支撑浏览与搜索；再多只会拖慢首次加载。
_MAX_PAGES = 8
#: 在线搜索最多翻几页。搜索结果通常一页内就够（registry 会按相关度排）。
_MAX_SEARCH_PAGES = 2
_PAGE_LIMIT = 100

_CACHE_RELPATH = os.path.join("data", "mcp_market_index.json")
_CACHE_TTL = 12 * 3600


class McpMarketError(RuntimeError):
    """registry 不可用（网络 / 结构异常）。调用方按「市场暂不可用」处理。"""


def _cache_path() -> str:
    return os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", _CACHE_RELPATH)


def _load_cache() -> Optional[List[Dict[str, Any]]]:
    try:
        with open(_cache_path(), "r", encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError):
        return None
    if not isinstance(data, dict):
        return None
    if (time.time() - float(data.get("_fetched_at") or 0)) > _CACHE_TTL:
        return None
    rows = data.get("servers")
    return rows if isinstance(rows, list) else None


def _save_cache(rows: List[Dict[str, Any]]) -> None:
    try:
        from file_atomic import atomic_write

        atomic_write(_cache_path(),
                     json.dumps({"_fetched_at": time.time(), "servers": rows},
                                ensure_ascii=False),
                     0o644)
    except (OSError, ImportError, ValueError):
        pass


def _http_json(url: str) -> Dict[str, Any]:
    req = urllib.request.Request(url, headers={"User-Agent": _UA, "Accept": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=_TIMEOUT) as resp:
            return json.loads(resp.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as exc:
        raise McpMarketError(f"HTTP {exc.code}") from exc
    except (urllib.error.URLError, OSError, ValueError) as exc:
        raise McpMarketError(f"请求失败：{exc}") from exc


def _endpoint_from(server: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    """把一个 registry 条目归一成端点记录。无法接入时返回 None。

    ## 优先级：远程优先

    远程（`remotes`）不需要本机装任何东西，风险最低，优先取。
    只有在没有远程形态时才退到本地包（`packages`），因为那要求本机有
    对应的运行时（npx / uvx）。

    ## 为什么不合并多个形态

    同一个 server 可能同时提供远程与本地包。这里**只取一个**作为端点，
    因为本工具的端点库是「一个 key 一条记录」，多形态并存会让
    「当前活动端点」「健康检查」这些语义变模糊。需要另一种形态时，
    用户可以再从市场装一次（换一个 key）。
    """
    name = str(server.get("name") or "").strip()
    if not name:
        return None

    remotes = server.get("remotes")
    if isinstance(remotes, list):
        for r in remotes:
            if not isinstance(r, dict):
                continue
            url = str(r.get("url") or "").strip()
            if not url.startswith(("http://", "https://")):
                continue
            return {
                "key": _key_from_name(name),
                "name": str(server.get("title") or name).strip(),
                "url": url,
                "transport": "streamable-http",
                "install_kind": "remote",
                "registry_name": name,
                "version": str(server.get("version") or ""),
                "description": str(server.get("description") or "").strip(),
                "website": str(server.get("websiteUrl") or "").strip(),
            }

    packages = server.get("packages")
    if isinstance(packages, list):
        for p in packages:
            if not isinstance(p, dict):
                continue
            ident = str(p.get("identifier") or "").strip()
            if not ident:
                continue
            hint = str(p.get("runtimeHint") or "").strip()
            # 没有 runtimeHint 时按 registryType 推断（npx / uvx 是两大惯例）
            if not hint:
                rtype = str(p.get("registryType") or "").lower()
                hint = "npx" if rtype == "npm" else ("uvx" if rtype == "pypi" else "")
            if not hint:
                continue
            # 只支持 stdio：本工具的端点库对 stdio 端点用 command + args 表达
            transport = (p.get("transport") or {}).get("type")
            if transport and transport != "stdio":
                continue
            args: List[str] = []
            for ra in (p.get("runtimeArguments") or []):
                if isinstance(ra, dict) and ra.get("value") is not None:
                    args.append(str(ra.get("value")))
            # 环境变量：原样带出，安装时提示用户填写（值不入库）
            envs = [
                {"name": str(e.get("name")), "required": bool(e.get("isRequired")),
                 "description": str(e.get("description") or "")}
                for e in (p.get("environmentVariables") or [])
                if isinstance(e, dict) and e.get("name")
            ]
            return {
                "key": _key_from_name(name),
                "name": str(server.get("title") or name).strip(),
                "url": "",
                "transport": "stdio",
                "command": hint,
                "args": args + [ident],
                "install_kind": "package",
                "registry_name": name,
                "version": str(server.get("version") or ""),
                "description": str(server.get("description") or "").strip(),
                "website": str(server.get("websiteUrl") or "").strip(),
                "env": envs,
            }
    return None


def _key_from_name(name: str) -> str:
    """把 registry 名转成端点 key。

    ## 为什么不能只取最后一段

    registry 名形如 `io.github.owner/my-server`。只取 `my-server` 会大量撞名：
    实测 777 条里「只取末段」只有 300 个唯一 key，其中 `mcp` 这一个就出现
    76 次（不同厂商都叫 `.../mcp`）。

    端点库是「一个 key 一条记录」，撞名等于互相覆盖。

    ## 做法：末段 + 反向域名倒序

    `io.github.owner/my-server` → `my-server-owner`
    （取 owner 段补在后面；仍撞名时由调用方加数字后缀）

    保留末段在前，是因为用户按 key 排序时先看到有意义的服务名。
    """
    parts = [x for x in name.replace("\\", "/").split("/") if x]
    tail = parts[-1] if parts else "mcp-server"
    owner = ""
    if len(parts) >= 2:
        candidate = parts[-2]
        # 反向域名形态 `io.github.owner/server`：倒数第二段是 `io.github.owner`。
        # 只取它的**最后一段**（`owner`），否则 key 会变成
        # `my-server-io.github.owner` —— 太长且没增加可辨识度。
        if "/" not in candidate and "." in candidate:
            segs = [x for x in candidate.split(".") if x]
            candidate = segs[-1] if segs else candidate
        if candidate and candidate.lower() not in ("io", "com", "dev", "org", "net", "ai"):
            owner = candidate

    def _clean(seg: str) -> str:
        return "".join(c if (c.isalnum() or c in "-_.") else "-" for c in seg).lower().strip("-._")

    base = _clean(tail) or "mcp-server"
    own = _clean(owner)
    return f"{base}-{own}" if own else base


def fetch_index(force: bool = False) -> List[Dict[str, Any]]:
    """抓取并缓存 registry 索引（最多 `_MAX_PAGES` 页）。"""
    if not force:
        cached = _load_cache()
        if cached is not None:
            return cached

    rows: List[Dict[str, Any]] = []
    cursor: Optional[str] = None
    pages = 0
    while pages < _MAX_PAGES:
        url = f"{REGISTRY_BASE}?limit={_PAGE_LIMIT}"
        if cursor:
            url += f"&cursor={urllib.request.quote(cursor, safe='')}"
        payload = _http_json(url)
        servers = payload.get("servers")
        if not isinstance(servers, list):
            raise McpMarketError("registry 返回结构异常（缺 servers 数组）")
        for item in servers:
            server = item.get("server") if isinstance(item, dict) else None
            if not isinstance(server, dict):
                continue
            row = _endpoint_from(server)
            if row:
                rows.append(row)
        # 注：这里不去重，交给 _dedupe_by_registry() 统一处理 ——
        # 同一 server 的多个版本可能分布在不同页，逐页去重会漏。
        cursor = (payload.get("metadata") or {}).get("nextCursor")
        pages += 1
        if not cursor:
            break

    rows = _dedupe_by_registry(rows)
    _save_cache(rows)
    return rows


def _version_key(v: str) -> tuple:
    """把 `1.10.2` 这类版本串转成可比较的元组。非数字段按 0 处理。"""
    out = []
    for seg in str(v or "").replace("-", ".").split("."):
        try:
            out.append(int(seg))
        except ValueError:
            out.append(0)
    return tuple(out)


def _dedupe_by_registry(rows: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """同一 registry 条目只保留**最新版本**。

    ## 为什么必须去重

    registry 里同一个 server 的多个版本是**并列**返回的：
    实测 `ac.compare/air-conditioners` 同时出现 1.0.0 与 1.1.0，
    `.../mcp` 这类常见名更是一个 key 出现 76 次。

    端点库是「一个 key 一条记录」，重复条目会让市场里同一个服务
    出现好几行，且用户点「安装」时不知道装的是哪个版本。

    ## 保留规则

    按 `version` 语义比较取最大；版本号无法比较时保留**先出现的**
    （registry 默认按发布时间倒序，先出现的通常更新）。
    """
    best: Dict[str, Dict[str, Any]] = {}
    for row in rows:
        key = row.get("registry_name") or row.get("key") or ""
        prev = best.get(key)
        if prev is None:
            best[key] = row
            continue
        if _version_key(row.get("version")) > _version_key(prev.get("version")):
            best[key] = row
    return list(best.values())


def search(query: str = "", limit: int = 60) -> Dict[str, Any]:
    """按关键词搜 registry。

    ## 为什么必须走线上查询（2026-12-02 实测修正）

    registry 的**默认排序是名字字母序**。原先设计成「本地缓存全量索引 +
    本地过滤」，但实测：抓 8 页（800 条）后去重得到 372 条，**全部落在
    字母 `a` 段**（`ac.compare/...` 到 `ai.auralogs/...`）。

    也就是说本地缓存只能看到以 a 开头的服务 —— 搜 `filesystem` 命中 0，
    而 registry 里明明有 `com.pulsemcp/remote-filesystem`。

    这类「看起来能用、实际只覆盖一小片」的实现比没有更糟：用户会以为
    市场里就只有这些。所以搜索一律走 registry 的 `?search=` 在线查询。

    ## 空查询怎么办

    空查询返回 `featured()`（首屏那批），不返回「按字母序的前 N 个」——
    因为那同样会让人误以为全站只有 a 开头的服务。
    """
    q = (query or "").strip()
    if not q:
        payload = featured(limit=limit)
        payload["query"] = ""
        return payload

    rows: List[Dict[str, Any]] = []
    cursor: Optional[str] = None
    pages = 0
    while pages < _MAX_SEARCH_PAGES and len(rows) < limit * 2:
        url = (f"{REGISTRY_BASE}?search={urllib.request.quote(q, safe='')}"
               f"&limit={_PAGE_LIMIT}")
        if cursor:
            url += f"&cursor={urllib.request.quote(cursor, safe='')}"
        payload = _http_json(url)
        servers = payload.get("servers")
        if not isinstance(servers, list):
            raise McpMarketError("registry 返回结构异常（缺 servers 数组）")
        for item in servers:
            server = item.get("server") if isinstance(item, dict) else None
            if not isinstance(server, dict):
                continue
            row = _endpoint_from(server)
            if row:
                rows.append(row)
        cursor = (payload.get("metadata") or {}).get("nextCursor")
        pages += 1
        if not cursor:
            break

    rows = _dedupe_by_registry(rows)
    return {
        "results": rows[:limit],
        "total": len(rows),
        "query": q,
        "source": "registry",
    }


#: 首屏取样词（2026-12-02）。
#
# registry 没有「热门排行」接口，也没有安装量字段。因此首屏用一组
# **常见用途词**分别在线搜一次，合并去重后给出。
# 词表刻意少而宽：每个都对应一类真实需求。
FEATURED_QUERIES = ("filesystem", "github", "database", "search")


#: 首屏清单缓存（2026-12-04）。
#
# ## 为什么需要
#
# `featured()` 要跑 4 个用途词、每次都**走线上**（`search()` 刻意不吃本地
# 索引，因为索引只覆盖字母 a 段）。实测 **8.9 秒** —— 每次打开 MCP 市场
# 都等这么久不可接受。
#
# ## 为什么单独缓存，不复用 `_load_cache()`
#
# 那个缓存的是「按名字抓的前 8 页」（全在 a 段），是给**浏览**用的
# 兜底数据；而 featured 是「按用途词搜出来的清单」。两者语义不同，
# 混用会把 a 段的 372 条当成首屏。
_MCP_FEATURED_CACHE = os.path.join("data", "mcp_market_featured.json")
_MCP_FEATURED_TTL = 6 * 3600


def _featured_cache_path() -> str:
    return os.path.join(os.path.dirname(os.path.abspath(__file__)), "..",
                        _MCP_FEATURED_CACHE)


def _load_featured_cache() -> Optional[Dict[str, Any]]:
    try:
        with open(_featured_cache_path(), "r", encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError):
        return None
    if not isinstance(data, dict):
        return None
    if (time.time() - float(data.get("_fetched_at") or 0)) > _MCP_FEATURED_TTL:
        return None
    return data


def _save_featured_cache(payload: Dict[str, Any]) -> None:
    try:
        from file_atomic import atomic_write
        out = dict(payload)
        out["_fetched_at"] = time.time()
        atomic_write(_featured_cache_path(),
                     json.dumps(out, ensure_ascii=False), 0o644)
    except (OSError, ImportError, ValueError):
        pass


def featured(limit: int = 60) -> Dict[str, Any]:
    """首屏清单：多个用途词分别搜 → 按 registry 名去重。

    ## 为什么不直接取「前 N 个」

    registry 默认按名字字母序返回，直接取前 60 个只会得到 `ac.*` / `ad.*`
    那一小片（实测：800 条抓下来全在字母 a 段）。用户会以为市场里只有这些。

    多词取样至少覆盖几个真实用途，比「字母序前 N」更接近「能用的清单」。
    """
    cached = _load_featured_cache()
    if cached is not None:
        rows = cached.get("results") or []
        return {
            "results": rows[:limit],
            "total": int(cached.get("total") or len(rows)),
            "queries": cached.get("queries") or list(FEATURED_QUERIES),
            "failures": [],
            "source": "cache",
            "cache_hit": True,
        }

    merged: Dict[str, Dict[str, Any]] = {}
    failures: List[str] = []
    for q in FEATURED_QUERIES:
        try:
            payload = search(q, limit=limit)
        except McpMarketError as exc:
            failures.append(f"{q}: {exc}")
            continue
        for row in payload.get("results") or []:
            key = row.get("registry_name") or row.get("key")
            if key and key not in merged:
                merged[key] = row
    rows = list(merged.values())
    payload = {
        "results": rows[:limit],
        "total": len(rows),
        "queries": list(FEATURED_QUERIES),
        "failures": failures,
        "source": "registry",
    }
    # 只在有结果时缓存（全失败时缓存空表会让用户 6 小时看不到东西）
    if rows:
        _save_featured_cache(payload)
    return payload


def describe(registry_name: str) -> Optional[Dict[str, Any]]:
    """按 registry 名精确取一条（供安装前二次确认）。

    ## 为什么走线上而不是查本地索引

    本地缓存只覆盖**首次抓取的那几页**（registry 按字母序返回，实测 8 页
    全落在 `a` 段）。用它做「名字是否存在」的判断会把绝大多数合法名字
    误判成不存在。

    做法：用名字的**最后一段**做 search，再在结果里精确匹配 `registry_name`。
    最后一次段通常是服务名（如 `remote-filesystem`），比整串更适合当搜索词。
    """
    target = (registry_name or "").strip()
    if not target:
        return None
    tail = target.replace("\\", "/").split("/")[-1].strip()
    if not tail:
        return None
    try:
        payload = search(tail, limit=100)
    except McpMarketError:
        return None
    for row in payload.get("results") or []:
        if row.get("registry_name") == target:
            return row
    return None
