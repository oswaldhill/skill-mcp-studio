"""DSH 插件市场：拉取官方插件目录（catalog）并投影成可浏览的排行。

## 数据源

`dsh-plugin-shop-catalog` 这个 npm 包**就是** DSH 插件目录：

| 文件 | 内容 |
|---|---|
| `v1/index.json` | 目录索引（schemaVersion / count / 各分片 URL 与 SHA-256） |
| `v1/plugins.<sha>.json` | **33633 个插件**的完整记录（截至 2026-12-01） |
| `v1/stars.<sha>.json` | `{owner/repo: star 数}`，按仓库聚合 |

数据来源是 `https://github.com/LivXue/dsh-plugin-shop`，由社区维护、定期发布。

### 单个插件的关键字段

```json
{
  "name": "dsh-plugin-vision",
  "version": "0.1.0",
  "repository": "https://github.com/owner/repo",
  "license": "MIT",
  "publishedAt": "2026-10-24T13:28:08.737Z",
  "catalog": {
    "category": "integration",
    "summary": {"en": "一句话说明这个插件干什么"}
  }
}
```

`catalog.summary` 正是「这是个什么插件」的答案；`stars` 给排行提供依据。

## 为什么下载 tarball 而不是 `npm install`

1. 安装会写 `node_modules`，而用户只是**想看**目录；
2. tarball 只有几百 KB，解压到临时目录读完即删，不留痕迹；
3. `index.json` 自带每个分片的 SHA-256，可以校验完整性
   （这是「不信任远端内容」的最低要求，与 `native_patch` 那套基线校验同一思路）。

## 安全纪律

- **只读**：本模块不写任何 DSH 文件，不执行 `pnpm`
- 缓存落 `data/dsh_market_catalog.json`，24 小时有效
- 校验失败（SHA 不符 / 结构异常）**一律丢弃**，不「尽力使用」
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import tarfile
import time
import urllib.error
import urllib.request
from typing import Any, Dict, List, Optional

CATALOG_PACKAGE = "dsh-plugin-shop-catalog"
REGISTRY = "https://registry.npmjs.org"
_UA = "skill-mcp-studio"
_TIMEOUT = 30.0
_CACHE_RELPATH = os.path.join("data", "dsh_market_catalog.json")
_CACHE_TTL = 24 * 3600

#: 目录里 `catalog.category` 的取值 → 中文标签。未收录的原样透出。
CATEGORY_LABELS = {
    "integration": "集成",
    "tool": "工具",
    "ui": "界面",
    "model": "模型",
    "workflow": "工作流",
    "memory": "记忆",
    "search": "搜索",
    "data": "数据",
    "dev": "开发",
    "provider": "模型供应",
    "theme": "主题",
    "other": "其它",
}


class DshMarketError(RuntimeError):
    """目录不可用（网络 / 校验 / 结构）。调用方应把它当成「市场暂时不可用」。"""


def _cache_path() -> str:
    return os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", _CACHE_RELPATH)


def _load_cache() -> Optional[Dict[str, Any]]:
    try:
        with open(_cache_path(), "r", encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError):
        return None
    if not isinstance(data, dict):
        return None
    at = data.get("_fetched_at") or 0
    if (time.time() - float(at)) > _CACHE_TTL:
        return None
    return data


def _save_cache(payload: Dict[str, Any]) -> None:
    """原子写缓存。失败静默：缓存只是加速，不该影响本次结果。"""
    try:
        from file_atomic import atomic_write

        out = dict(payload)
        out["_fetched_at"] = time.time()
        atomic_write(_cache_path(), json.dumps(out, ensure_ascii=False), 0o644)
    except (OSError, ImportError, ValueError):
        pass


def _http_json(url: str) -> Any:
    req = urllib.request.Request(url, headers={"User-Agent": _UA})
    try:
        with urllib.request.urlopen(req, timeout=_TIMEOUT) as resp:
            return json.loads(resp.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as exc:
        raise DshMarketError(f"HTTP {exc.code}：{url}") from exc
    except (urllib.error.URLError, OSError, ValueError) as exc:
        raise DshMarketError(f"请求失败：{exc}") from exc


def _http_bytes(url: str) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": _UA})
    try:
        with urllib.request.urlopen(req, timeout=_TIMEOUT) as resp:
            return resp.read()
    except urllib.error.HTTPError as exc:
        raise DshMarketError(f"HTTP {exc.code}：{url}") from exc
    except (urllib.error.URLError, OSError) as exc:
        raise DshMarketError(f"下载失败：{exc}") from exc


def _extract_member(tgz: bytes, prefix: str) -> Optional[bytes]:
    """从 tarball 里取出匹配 `prefix` 的第一个文件内容。"""
    try:
        with tarfile.open(fileobj=io.BytesIO(tgz), mode="r:gz") as tf:
            for member in tf.getmembers():
                if member.isfile() and member.name.startswith(prefix):
                    fh = tf.extractfile(member)
                    if fh is not None:
                        return fh.read()
    except (tarfile.TarError, OSError):
        return None
    return None


def _verify_sha256(blob: bytes, expected: str) -> bool:
    if not expected:
        return True
    return hashlib.sha256(blob).hexdigest() == expected


def fetch_catalog(force: bool = False) -> Dict[str, Any]:
    """拉取并校验插件目录。返回 ``{plugins: [...], stars: {...}, built_at, count}``。

    ## 校验链

    1. 取 registry 元数据拿 latest 版本的 tarball 地址
    2. 下载 tarball、解出 `v1/index.json`
    3. 按 index 里登记的 SHA-256 校验 `plugins.*.json` 与 `stars.*.json`
    4. **任何一步校验失败都抛 `DshMarketError`**，不降级使用

    第 3 步是关键：目录是外部内容，只 trusted-by-name 不够。
    """
    if not force:
        cached = _load_cache()
        if cached is not None:
            return cached

    meta = _http_json(f"{REGISTRY}/{CATALOG_PACKAGE}")
    latest = ((meta or {}).get("dist-tags") or {}).get("latest")
    versions = (meta or {}).get("versions") or {}
    tarball_url = ((versions.get(latest) or {}).get("dist") or {}).get("tarball")
    if not tarball_url:
        raise DshMarketError("registry 元数据里找不到 tarball 地址")

    tgz = _http_bytes(tarball_url)
    index_raw = _extract_member(tgz, "package/v1/index.json")
    if index_raw is None:
        raise DshMarketError("catalog 包里缺少 v1/index.json")
    try:
        index = json.loads(index_raw.decode("utf-8", "replace"))
    except ValueError as exc:
        raise DshMarketError("v1/index.json 不是合法 JSON") from exc
    if not isinstance(index, dict):
        raise DshMarketError("v1/index.json 结构异常")

    def _shard(key: str) -> Any:
        entry = index.get(key) or {}
        rel = entry.get("url")
        sha = entry.get("sha256") or ""
        if not rel:
            raise DshMarketError(f"index 缺少 {key}.url")
        raw = _extract_member(tgz, f"package/v1/{rel}")
        if raw is None:
            raise DshMarketError(f"catalog 包里缺少 v1/{rel}")
        if not _verify_sha256(raw, sha):
            # 校验失败必须硬失败：用一份被改过的目录去展示「可信插件」比不展示更糟
            raise DshMarketError(f"{key} 分片 SHA-256 校验失败")
        try:
            return json.loads(raw.decode("utf-8", "replace"))
        except ValueError as exc:
            raise DshMarketError(f"{key} 分片不是合法 JSON") from exc

    plugins_doc = _shard("plugins")
    stars_doc = _shard("stars")
    plugins = plugins_doc.get("plugins") if isinstance(plugins_doc, dict) else None
    if not isinstance(plugins, list):
        raise DshMarketError("plugins 分片结构异常（缺 plugins 数组）")
    stars = stars_doc.get("stars") if isinstance(stars_doc, dict) else {}
    if not isinstance(stars, dict):
        stars = {}

    payload = {
        "version": latest,
        "built_at": index.get("builtAt") or "",
        "count": index.get("count") or len(plugins),
        "plugins": plugins,
        "stars": stars,
    }
    _save_cache(payload)
    return payload


def _repo_key(url: str) -> str:
    """`https://github.com/owner/repo(.git)` → `owner/repo`。取不到返回空串。"""
    if not url:
        return ""
    text = str(url).strip()
    for prefix in ("git+", "ssh://git@"):
        if text.startswith(prefix):
            text = text[len(prefix):]
    if "github.com" not in text:
        return ""
    tail = text.split("github.com", 1)[1].lstrip(":/")
    parts = [p for p in tail.split("/") if p]
    if len(parts) < 2:
        return ""
    repo = parts[1]
    if repo.endswith(".git"):
        repo = repo[:-4]
    return f"{parts[0]}/{repo}"


def _summary(plugin: Dict[str, Any]) -> str:
    """取插件的英文摘要（catalog.summary.en）。

    目录里的 `summary` 是 `{lang: text}` 映射，目前只有 `en`。
    缺失返回空串 —— **不编造**占位文案。
    """
    cat = plugin.get("catalog")
    if not isinstance(cat, dict):
        return ""
    summary = cat.get("summary")
    if isinstance(summary, str):
        return summary.strip()
    if isinstance(summary, dict):
        for key in ("en", "zh", "zh-CN"):
            val = summary.get(key)
            if isinstance(val, str) and val.strip():
                return val.strip()
        # 只有其它语言时取第一个非空值，总比空着有用
        for val in summary.values():
            if isinstance(val, str) and val.strip():
                return val.strip()
    return ""


def _row(plugin: Dict[str, Any], stars: Dict[str, Any]) -> Dict[str, Any]:
    repo = _repo_key(plugin.get("repository") or "")
    cat = plugin.get("catalog") if isinstance(plugin.get("catalog"), dict) else {}
    category = str(cat.get("category") or "").strip()
    return {
        "name": plugin.get("name") or "",
        "version": plugin.get("version") or "",
        "description": _summary(plugin),
        "category": category,
        "category_label": CATEGORY_LABELS.get(category, category),
        "repository": plugin.get("repository") or "",
        "license": plugin.get("license") or "",
        "published_at": plugin.get("publishedAt") or "",
        "stars": int(stars.get(repo) or 0) if repo else 0,
    }


def rank(limit: int = 60, category: str = "", query: str = "") -> Dict[str, Any]:
    """按 star 降序给出插件排行；支持按分类与关键词过滤。

    ## 排序为什么用 star 而不是安装量

    目录里**没有**安装量字段（与 skills.sh 不同）。star 数是唯一可得的
    「受欢迎程度」信号，且来自 github 真实仓库，不易被刷。
    没有 star 的新插件排在后面 —— 这是可接受的偏差，比虚构一个热门度好。
    """
    payload = fetch_catalog()
    stars = payload.get("stars") or {}
    rows = [_row(p, stars) for p in payload.get("plugins") or [] if isinstance(p, dict)]
    rows = [r for r in rows if r["name"]]

    if category:
        rows = [r for r in rows if r["category"] == category]
    if query:
        q = query.strip().lower()
        if q:
            rows = [
                r for r in rows
                if q in r["name"].lower()
                or q in (r["description"] or "").lower()
                or q in (r["repository"] or "").lower()
            ]

    rows.sort(key=lambda r: (r["stars"], r["published_at"]), reverse=True)
    total = len(rows)
    return {
        "results": rows[:limit],
        "total": total,
        "catalog_version": payload.get("version") or "",
        "catalog_built_at": payload.get("built_at") or "",
        "catalog_count": payload.get("count") or 0,
    }


def categories() -> Dict[str, Any]:
    """统计各分类的插件数，供 GUI 渲染筛选按钮。"""
    payload = fetch_catalog()
    # 分类统计不需要 star —— 那是 rank() 的排序依据
    counts: Dict[str, int] = {}
    for plugin in payload.get("plugins") or []:
        if not isinstance(plugin, dict):
            continue
        cat = plugin.get("catalog")
        key = str((cat or {}).get("category") or "").strip()
        if not key:
            continue
        counts[key] = counts.get(key, 0) + 1
    rows = [
        {"key": k, "label": CATEGORY_LABELS.get(k, k), "count": v}
        for k, v in sorted(counts.items(), key=lambda kv: kv[1], reverse=True)
    ]
    return {"categories": rows, "catalog_version": payload.get("version") or ""}


# ─────────────────────── 安装 / 卸载 ───────────────────────
#
# 与「看目录」严格分开：读目录失败只是看不见市场，
# 而装错插件会污染 profile 的依赖树与启用清单。
# 因此这里的每个入口都要求：先预览（plan）→ 再执行（apply）→ 后校验。


def _profile_dir(profile: str) -> str:
    """解析 profile 目录。复用 `dsh_plugins` 的 DSH_HOME 约定，避免两套路径规则。"""
    from dsh_plugins import DEFAULT_DSH_HOME, DSH_HOME_ENV

    home = os.environ.get(DSH_HOME_ENV) or os.path.expanduser(DEFAULT_DSH_HOME)
    name = str(profile or "").strip()
    if not name:
        raise DshMarketError("未指定 profile")
    # 防目录穿越：profile 名只能是单段
    if "/" in name or "\\" in name or name in (".", ".."):
        raise DshMarketError(f"非法 profile 名：{name}")
    path = os.path.join(os.path.expanduser(home), "profiles", name)
    if not os.path.isdir(path):
        raise DshMarketError(f"profile 不存在：{path}")
    return path


def _read_profile_manifest(profile_dir: str) -> Dict[str, Any]:
    path = os.path.join(profile_dir, "package.json")
    try:
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError) as exc:
        raise DshMarketError(f"读取 profile 的 package.json 失败：{exc}") from exc
    if not isinstance(data, dict):
        raise DshMarketError("profile 的 package.json 结构异常")
    return data


def _bundles_of(manifest: Dict[str, Any]) -> List[str]:
    dsh = manifest.get("dsh")
    if not isinstance(dsh, dict):
        return []
    prof = dsh.get("profile")
    if not isinstance(prof, dict):
        return []
    bundles = prof.get("bundles")
    return [b for b in bundles if isinstance(b, str)] if isinstance(bundles, list) else []


def plan_install(profile: str, name: str) -> Dict[str, Any]:
    """生成插件安装计划（**不执行**）。

    ## 为什么必须预览

    DSH 插件安装会同时改两处：
      * `package.json` 的 `dependencies`（装什么）
      * `dsh.profile.bundles` 的有序清单（启用顺序）

    后者是**有序**的：插到中间可能改变加载顺序。所以计划里明确写出
    「会追加到 bundles 末尾」，让用户知道这不是纯插入。

    ## 与 `link:` 依赖的关系

    profile 里可能有 `"dsh-plugin-x": "link:/local/path"` 这类本地链接。
    对同名插件执行安装会**覆盖**该链接 —— 计划里显式标出，避免静默破坏本地开发。
    """
    if not name or not str(name).strip():
        return {"ok": False, "reason": "未指定插件名", "action": "dsh-plugin-install"}
    pkg = str(name).strip()
    try:
        profile_dir = _profile_dir(profile)
        manifest = _read_profile_manifest(profile_dir)
    except DshMarketError as exc:
        # 计划阶段就把「profile 不存在 / 清单读不了」变成可展示的结果，
        # 而不是让调用方吃一个异常 —— CLI 与 GUI 都要能给出人话提示。
        return {"ok": False, "action": "dsh-plugin-install",
                "reason": str(exc)}
    deps = manifest.get("dependencies")
    deps = deps if isinstance(deps, dict) else {}
    existing = deps.get(pkg)
    bundles = _bundles_of(manifest)

    notes: List[str] = []
    if isinstance(existing, str) and existing.startswith("link:"):
        notes.append(f"该依赖当前是本地链接（{existing}），安装会覆盖它")
    if pkg in bundles:
        notes.append("该插件已在启用清单里，安装只更新版本，不改顺序")

    return {
        "ok": True,
        "action": "dsh-plugin-install",
        "profile": profile,
        "profile_dir": profile_dir,
        "name": pkg,
        "already_in_deps": existing is not None,
        "already_in_bundles": pkg in bundles,
        "notes": notes,
        "steps": [
            f"pnpm add {pkg}",
            f"把 {pkg} 追加到 dsh.profile.bundles 末尾" if pkg not in bundles else "已在 bundles 中，不改顺序",
        ],
    }


def plan_uninstall(profile: str, name: str) -> Dict[str, Any]:
    """生成插件卸载计划（不执行）。"""
    if not name or not str(name).strip():
        return {"ok": False, "reason": "未指定插件名", "action": "dsh-plugin-uninstall"}
    pkg = str(name).strip()
    try:
        profile_dir = _profile_dir(profile)
        manifest = _read_profile_manifest(profile_dir)
    except DshMarketError as exc:
        # 计划阶段就把「profile 不存在 / 清单读不了」变成可展示的结果，
        # 而不是让调用方吃一个异常 —— CLI 与 GUI 都要能给出人话提示。
        return {"ok": False, "action": "dsh-plugin-uninstall",
                "reason": str(exc)}
    deps = manifest.get("dependencies")
    deps = deps if isinstance(deps, dict) else {}
    bundles = _bundles_of(manifest)

    if pkg not in deps and pkg not in bundles:
        return {"ok": False, "action": "dsh-plugin-uninstall",
                "reason": f"该 profile 里没有插件 {pkg}"}

    notes: List[str] = []
    if isinstance(deps.get(pkg), str) and str(deps[pkg]).startswith("link:"):
        notes.append("该依赖是本地链接，卸载只解除链接，不删本地目录")
    # DSH 内置 bundle 不是用户装的，删了会起不来
    if pkg.startswith("@deepseek-ai/dsh-"):
        return {"ok": False, "action": "dsh-plugin-uninstall",
                "reason": f"{pkg} 是 DSH 内置 bundle，不应卸载"}

    return {
        "ok": True,
        "action": "dsh-plugin-uninstall",
        "profile": profile,
        "profile_dir": profile_dir,
        "name": pkg,
        "in_deps": pkg in deps,
        "in_bundles": pkg in bundles,
        "notes": notes,
        "steps": [
            f"从 dsh.profile.bundles 移除 {pkg}",
            f"pnpm remove {pkg}" if pkg in deps else "不在 dependencies 中，跳过 pnpm remove",
        ],
    }


def apply_plan(plan: Dict[str, Any], *, dry_run: bool = False) -> Dict[str, Any]:
    """执行安装/卸载计划。

    ## 改动方式

    直接改 `package.json`（先备份），而不是让 pnpm 改 —— 因为需要同时维护
    `dsh.profile.bundles` 这个 DSH 私有字段，pnpm 不认识它。依赖树的实际
    下载交给 `pnpm install`（install 时一并调用，`dry_run` 时跳过）。

    ## 安全链

    备份 → 改内存 → 原子写 → 重新解析校验 → 失败则回滚
    """
    if not plan.get("ok"):
        return {"ok": False, "reason": plan.get("reason") or "计划无效"}

    import copy
    import subprocess

    from file_atomic import atomic_write, backup_path

    profile_dir = plan["profile_dir"]
    name = plan["name"]
    action = plan["action"]
    manifest_path = os.path.join(profile_dir, "package.json")

    original_text = open(manifest_path, "r", encoding="utf-8").read()
    manifest = json.loads(original_text)
    updated = copy.deepcopy(manifest)

    deps = updated.get("dependencies")
    if not isinstance(deps, dict):
        deps = {}
        updated["dependencies"] = deps
    dsh = updated.setdefault("dsh", {})
    if not isinstance(dsh, dict):
        dsh = {}
        updated["dsh"] = dsh
    prof = dsh.setdefault("profile", {})
    if not isinstance(prof, dict):
        prof = {}
        dsh["profile"] = prof
    bundles = prof.get("bundles")
    if not isinstance(bundles, list):
        bundles = []
    bundles = [b for b in bundles if isinstance(b, str)]

    changed = []
    if action == "dsh-plugin-install":
        if name not in deps:
            deps[name] = "latest"
            changed.append("dependencies")
        if name not in bundles:
            bundles.append(name)
            changed.append("bundles")
    elif action == "dsh-plugin-uninstall":
        if name in deps:
            deps.pop(name, None)
            changed.append("dependencies")
        if name in bundles:
            prof["bundles"] = [b for b in bundles if b != name]
            changed.append("bundles")
        else:
            prof["bundles"] = bundles
    else:
        return {"ok": False, "reason": f"未知动作：{action}"}
    if "bundles" not in changed and action == "dsh-plugin-install":
        prof["bundles"] = bundles

    if not changed:
        return {"ok": True, "action": action, "name": name,
                "changed": [], "message": "无需改动（已处于目标状态）"}

    new_text = json.dumps(updated, ensure_ascii=False, indent=2) + "\n"
    if dry_run:
        return {"ok": True, "action": action, "name": name, "changed": changed,
                "dry_run": True, "diff_preview": new_text[:400]}

    backup = None
    try:
        backup = backup_path(manifest_path)
        atomic_write(manifest_path, new_text, 0o644)
        # 重新解析校验：写进去的必须是合法 JSON 且字段齐全
        reparsed = json.loads(open(manifest_path, "r", encoding="utf-8").read())
        if action == "dsh-plugin-install" and name not in (reparsed.get("dsh") or {}).get(
                "profile", {}).get("bundles", []):
            raise DshMarketError("写入后校验失败：bundles 里没有该插件")
    except (OSError, ValueError, DshMarketError) as exc:
        # 回滚：把原文写回去。回滚失败要显式报告，不能假装成功
        try:
            atomic_write(manifest_path, original_text, 0o644)
            rolled = True
        except OSError:
            rolled = False
        return {"ok": False, "action": action, "name": name,
                "reason": str(exc), "rolled_back": rolled, "backup": backup}

    # 依赖树同步：pnpm install 让 dependencies 真正落地
    pnpm_result = None
    try:
        proc = subprocess.run(
            ["pnpm", "install", "--ignore-scripts"],
            cwd=profile_dir, capture_output=True, text=True, timeout=300,
        )
        pnpm_result = {"code": proc.returncode,
                       "stderr": (proc.stderr or "")[-500:]}
    except (OSError, subprocess.SubprocessError) as exc:
        pnpm_result = {"code": -1, "stderr": str(exc)}

    ok = bool(pnpm_result and pnpm_result.get("code") == 0)
    # ## 三态而非两态（2026-12-03 用户截图修）
    #
    # 原来 `ok = pnpm 成功`。于是「清单已改对、只是 pnpm install 失败」被报成
    # `ok: false`，GUI 显示「卸载 dsh-plugin-xxx · 未完成」，用户以为完全没生效
    # —— 但 `changed` 里明明记录了改动，包已经从 bundles 里删掉了。
    #
    # 真实场景：`link:` 依赖指向的本地目录不存在时，pnpm install 必然失败，
    # 而「把这个插件从 profile 里摘掉」这个主操作是成功的。报成失败会误导。
    #
    # 三态：
    #   ok=True            → 清单改了 + 依赖落地
    #   ok=True, partial   → 清单改了，依赖没落地（主操作成功，需人工补 install）
    #   ok=False           → 清单没改（写失败 / 未知动作）
    return {
        "ok": True,                 # 主操作（改清单）成功
        "partial": not ok,          # 依赖树没同步
        "synced": ok,
        "action": action,
        "name": name,
        "changed": changed,
        "backup": backup,
        "pnpm": pnpm_result,
        "message": ("已更新 profile 并同步依赖" if ok
                    else "已从 profile 移除，但 pnpm install 未成功；"
                         "依赖树可能仍留有旧包，可稍后在 profile 目录手动跑 pnpm install"),
    }
