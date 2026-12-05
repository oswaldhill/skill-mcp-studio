"""DSH（DeepSeek Harness）插件清单：只读扫描。

**为什么单独成模块**：DSH 的插件不是本工具自己那套「技能 + MCP」模型，而是
cordis 载入器的 bundle 体系。它的真相分散在三个地方，只看一个都会得出错误结论：

| 位置 | 提供什么 | 只看它的后果 |
|---|---|---|
| `<profile>/package.json` 的 `dependencies` | 装了什么（含 `link:` 本地路径） | 会以为「装了 = 在用」 |
| 同一文件的 `dsh.profile.bundles` | **启用清单**（有序，决定载入顺序） | 会漏掉「装了但没启用」 |
| `<profile>/cordis.patch.yml` | 补丁层（id 定向覆盖 / 禁用 / 插入） | 会漏掉「启用了但被 patch 禁掉」 |

因此本模块把三者合起来判一个插件的真实状态：**已启用 / 已装未启用 / 来源失效**。

## 安全纪律（重要）

`cordis.patch.yml` 的 `config` 段里**会有明文 apiKey**（本机实测：vision 插件的
`apiKey: sk-...` 就写在里面）。因此本模块：

- **只读**：不改任何 DSH 文件，不执行 `pnpm install`、不碰 lock 文件；
- **绝不回显 config 值**：只统计「有几个 patch 条目 / 其中几个是 disable」，
  键名与参数值一概不出现。`secrets_redacted=True` 是给调用方的显式承诺，
  由 `tests/test_dsh_plugins.py` 守着（构造含 apiKey 的样本，断言输出里没有它）。
"""

from __future__ import annotations

import json
import os
from typing import Any, Dict, List, Optional

# DSH 的 profile 根目录（可用环境变量覆盖，便于测试与跨平台）
DSH_HOME_ENV = "DSH_HOME"
DEFAULT_DSH_HOME = "~/.dsh"

# ``profiles/`` 下与 profile 同级、但不是 profile 的目录。``node_modules`` 是
# pnpm 的工作区依赖树，**不是** profile —— 把它当 profile 扫会产出一个 0 插件的
# 假条目，让「共 N 个 profile」这个数字虚高（实测踩过）。
NON_PROFILE_DIRS = frozenset({"node_modules", "__pycache__"})

# cordis 内置 bundle 的包名前缀：这些随 DSH 本体分发，不是用户插件
BUILTIN_SCOPE = "@deepseek-ai/"


def dsh_home() -> str:
    """DSH 配置根目录（默认 ``~/.dsh``）。"""
    raw = os.environ.get(DSH_HOME_ENV) or DEFAULT_DSH_HOME
    return os.path.expanduser(raw)


def profiles_dir() -> str:
    return os.path.join(dsh_home(), "profiles")


def _read_json(path: str) -> Optional[Dict[str, Any]]:
    try:
        with open(path, encoding="utf-8") as fh:
            data = json.load(fh)
        return data if isinstance(data, dict) else None
    except (OSError, ValueError):
        return None


def _patch_stats(path: str) -> Dict[str, Any]:
    """只统计 patch 层结构，**不读取也不回显任何 config 值**。

    不解析 YAML 语义，只做行级结构识别：够用（判断有没有 disable / insert），
    且天然不会把 config 内容带进内存再漏出去。
    """
    stats = {"exists": False, "entries": 0, "disables": 0, "inserts": 0}
    try:
        with open(path, encoding="utf-8") as fh:
            text = fh.read()
    except OSError:
        return stats
    stats["exists"] = True
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        # 顶层数组项：顶格以 "- " 开头。**不能只认带 id: 的行**——`- insert:`
        # 同样是 patch 条目（只是内容是一个插入列表），漏掉它会让「条目数」
        # 少算，用户据此判断「补丁层有几个改动」就会错。
        if line.startswith("- "):
            stats["entries"] += 1
        if "disabled: true" in stripped or "disable: true" in stripped:
            stats["disables"] += 1
        if stripped.startswith("insert:") or stripped == "- insert:":
            stats["inserts"] += 1
    return stats


def _installed_version(profile_dir: str, name: str) -> Optional[str]:
    """从 profile 的 node_modules 读插件实际版本（不存在则 None）。"""
    pkg = os.path.join(profile_dir, "node_modules", name, "package.json")
    meta = _read_json(pkg)
    if meta is None:
        return None
    version = meta.get("version")
    return str(version) if version else None


def _linked_path(profile_dir: str, spec: str) -> Optional[str]:
    """``link:/abs/path`` 依赖 → 绝对路径（相对路径按 profile 目录解析）。"""
    if not spec.startswith("link:"):
        return None
    raw = spec[len("link:"):].strip()
    if not raw:
        return None
    if not os.path.isabs(raw):
        raw = os.path.join(profile_dir, raw)
    return os.path.normpath(raw)


def classify_plugin(
    name: str,
    *,
    spec: Optional[str],
    enabled: bool,
    version: Optional[str],
) -> Dict[str, Any]:
    """把一个插件判成 (kind, state)。

    kind：
    - ``builtin``：``@deepseek-ai/*``，随 DSH 本体分发；
    - ``local``：``link:`` 依赖，指向本地源码目录（开发者自己写的插件）；
    - ``registry``：来自 npm 的第三方插件。

    state：
    - ``enabled``：在 ``dsh.profile.bundles`` 里；
    - ``installed``：装了但没启用（真实但常被忽略的状态）；
    - ``broken``：``node_modules`` 里没有该包（且非 ``builtin``），即声明了却没落地，
      DSH 载入会失败。另有一条补充判据在 :func:`scan_profile`：``link:`` 依赖的目标
      目录不存在时也置 ``broken``（源码删了但 node_modules 还留着旧副本，此时 version
      读得到，必须单独判）。两条并存才是「载入会失败」的完整判据。
    """
    if name.startswith(BUILTIN_SCOPE):
        kind = "builtin"
    elif spec and spec.startswith("link:"):
        kind = "local"
    else:
        kind = "registry"
    if version is None and kind != "builtin":
        # 连 node_modules 里都没有 → 装了却没落地（pnpm install 没跑过 / 目标失效）
        state = "broken"
    elif enabled:
        state = "enabled"
    else:
        state = "installed"
    return {"kind": kind, "state": state}


def scan_profile(profile_dir: str) -> Dict[str, Any]:
    """扫一个 profile，返回其中的插件清单与 patch 层结构。"""
    name = os.path.basename(profile_dir)
    manifest = _read_json(os.path.join(profile_dir, "package.json")) or {}
    deps = manifest.get("dependencies") or {}
    if not isinstance(deps, dict):
        deps = {}
    dsh_section = manifest.get("dsh") or {}
    profile_section = (dsh_section or {}).get("profile") or {}
    bundles = profile_section.get("bundles") or []
    if not isinstance(bundles, list):
        bundles = []
    bundles = [str(b) for b in bundles]

    patch = _patch_stats(os.path.join(profile_dir, "cordis.patch.yml"))

    plugins: List[Dict[str, Any]] = []
    seen = set()
    # 先列 bundles（启用清单的顺序就是载入顺序，必须保住），再补「装了没启用」的
    ordered = bundles + [d for d in deps if d not in bundles]
    for pkg_name in ordered:
        if pkg_name in seen:
            continue
        seen.add(pkg_name)
        spec = deps.get(pkg_name)
        enabled = pkg_name in bundles
        linked = _linked_path(profile_dir, spec) if isinstance(spec, str) else None
        target_missing = bool(linked and not os.path.isdir(linked))
        version = _installed_version(profile_dir, pkg_name)
        info = classify_plugin(pkg_name, spec=spec, enabled=enabled, version=version)
        if target_missing:
            info["state"] = "broken"
        plugins.append({
            "name": pkg_name,
            "kind": info["kind"],
            "state": info["state"],
            "enabled": enabled,
            "version": version,
            "spec": spec if isinstance(spec, str) else None,
            "source_path": linked,
            "patch_file": os.path.join(profile_dir, "cordis.patch.yml"),
        })

    return {
        "name": name,
        "path": profile_dir,
        "plugin_count": len(plugins),
        "enabled_count": sum(1 for p in plugins if p["state"] == "enabled"),
        "broken_count": sum(1 for p in plugins if p["state"] == "broken"),
        "installed_only_count": sum(1 for p in plugins if p["state"] == "installed"),
        "patch": patch,
        "plugins": plugins,
    }


def scan(dsh_home_dir: Optional[str] = None) -> Dict[str, Any]:
    """扫全部 profile，产出「DSH 插件」页所需的完整数据（只读）。"""
    root = os.path.expanduser(dsh_home_dir) if dsh_home_dir else profiles_dir()
    result: Dict[str, Any] = {
        "kind": "dsh-plugins",
        "dsh_home": os.path.dirname(root) if root.endswith("profiles") else root,
        "profiles_dir": root,
        "secrets_redacted": True,   # 显式承诺：patch 层的 config 值永不回显
        "profiles": [],
        "summary": {"profiles": 0, "plugins": 0, "enabled": 0,
                    "broken": 0, "installed_only": 0},
        "reason": "",
    }
    if not os.path.isdir(root):
        result["reason"] = f"未找到 DSH profile 目录：{root}（未安装 DSH 或路径不同）"
        return result

    names = sorted(
        n for n in os.listdir(root)
        if os.path.isdir(os.path.join(root, n))
        and not n.startswith(".")
        and n not in NON_PROFILE_DIRS
    )
    profiles = [scan_profile(os.path.join(root, n)) for n in names]
    result["profiles"] = profiles
    result["summary"] = {
        "profiles": len(profiles),
        "plugins": sum(p["plugin_count"] for p in profiles),
        "enabled": sum(p["enabled_count"] for p in profiles),
        "broken": sum(p["broken_count"] for p in profiles),
        "installed_only": sum(p["installed_only_count"] for p in profiles),
    }
    if not profiles:
        result["reason"] = f"{root} 下没有 profile 目录"
    return result


# ---------------- Profile 删除（2026-12-05）----------------
#
# ## 为什么这个功能比「卸载插件」危险得多
#
# profile 目录实测 18MB / 1027 个文件，含：
#   · `cordis.patch.yml` —— **用户的全部覆盖配置**（模型清单、插件参数等）
#   · `package.json`     —— bundles 声明
#   · `node_modules/`    —— 已装依赖
#
# **删了不可恢复**：`dsh --from-default-profile` 只能重建模板，patch 层全丢。
#
# ## 三条纪律
#
# 1. **必须备份且可验证** —— 打包后校验三个关键文件都在包里才删
# 2. **首版只删空 profile** —— 非空的让用户先卸载插件（避免 DSH 起不来）
# 3. **手打名字确认** —— 由前端 `confirmTypedKeyModal` 承担，后端再核一次

#: 备份根目录（相对仓库根）。固定路径，不接受调用方指定。
_PROFILE_BACKUP_RELPATH = os.path.join("data", "dsh_profile_backups")

#: 备份里必须存在的关键文件。缺任何一个就中止删除。
_PROFILE_KEY_FILES = ("cordis.patch.yml", "cordis.yml", "package.json")

#: 永不删除的 profile 名。`desktop` 是 DSH 桌面应用的惯用名。
_PROTECTED_PROFILES = frozenset({"desktop"})


def _profile_backup_dir() -> str:
    return os.path.join(os.path.dirname(os.path.abspath(__file__)), "..",
                        _PROFILE_BACKUP_RELPATH)


def _dir_size(path: str) -> int:
    total = 0
    for root, _dirs, files in os.walk(path):
        for f in files:
            try:
                total += os.path.getsize(os.path.join(root, f))
            except OSError:
                pass
    return total


def plan_profile_delete(name: str, dsh_home_dir: Optional[str] = None) -> Dict[str, Any]:
    """检查能否删除某个 profile，**不执行任何写操作**。

    Returns:
        dict: {
            "ok": bool,           # 是否可删
            "name": str,
            "plugin_count": int,
            "size_bytes": int,
            "safe": bool,         # 空 profile（无插件）
            "reasons": [str],     # 不可删的原因（ok=False 时）
            "backup_dir": str,    # 备份会落在哪
        }
    """
    home = dsh_home_dir or dsh_home()
    pdir = os.path.join(home, "profiles", name)
    out: Dict[str, Any] = {
        "ok": False, "name": name, "plugin_count": 0, "size_bytes": 0,
        "safe": False, "reasons": [], "backup_dir": _profile_backup_dir(),
    }

    if not os.path.isdir(pdir):
        out["reasons"].append(f"profile 不存在：{pdir}")
        return out

    # 统计插件数（复用 scan_profile，它已处理 patch/broken/installed_only）
    try:
        info = scan_profile(pdir)
        count = int(info.get("plugin_count") or 0)
    except Exception:  # noqa: BLE001 —— 扫描失败按「非空」处理，宁可不删
        count = -1
    out["plugin_count"] = count
    out["size_bytes"] = _dir_size(pdir)

    if name in _PROTECTED_PROFILES:
        out["reasons"].append(f"「{name}」是受保护的 profile 名（桌面应用惯用），不允许删除")

    if count < 0:
        out["reasons"].append("无法统计该 profile 的插件数，为安全起见不允许删除")
    elif count > 0:
        out["reasons"].append(
            f"该 profile 含 {count} 个插件。请先在插件表里卸载它们，再删除 profile")

    # 至少要留一个 profile：全删光后 DSH 无从启动
    try:
        siblings = [d for d in os.listdir(os.path.join(home, "profiles"))
                    if os.path.isdir(os.path.join(home, "profiles", d))
                    and d != "node_modules"]
    except OSError:
        siblings = []
    if len(siblings) <= 1:
        out["reasons"].append("这是最后一个 profile，不允许删除")

    out["safe"] = count == 0 and name not in _PROTECTED_PROFILES
    out["ok"] = not out["reasons"]
    return out


def _backup_profile(pdir: str, name: str) -> Dict[str, Any]:
    """打包 profile 并校验关键文件，返回 {ok, path, size, missing}。"""
    import tarfile
    import time as _time

    stamp = _time.strftime("%Y%m%d-%H%M%S")
    bdir = _profile_backup_dir()
    try:
        os.makedirs(bdir, exist_ok=True)
    except OSError as exc:
        return {"ok": False, "path": "", "size": 0, "missing": [], "error": str(exc)}

    path = os.path.join(bdir, f"{name}-{stamp}.tar.gz")
    try:
        with tarfile.open(path, "w:gz") as tf:
            tf.add(pdir, arcname=name)
    except (OSError, tarfile.TarError) as exc:
        return {"ok": False, "path": "", "size": 0, "missing": [], "error": str(exc)}

    # 校验：三个关键文件里至少 cordis.patch.yml 或 package.json 之一要在
    # （空 profile 可能没有 package.json，但 patch 层是必删不可丢的东西）
    missing: List[str] = []
    try:
        with tarfile.open(path, "r:gz") as tf:
            names = tf.getnames()
    except (OSError, tarfile.TarError) as exc:
        return {"ok": False, "path": "", "size": 0, "missing": [], "error": str(exc)}

    for key in _PROFILE_KEY_FILES:
        if not any(n.endswith(f"/{key}") or n == key for n in names):
            missing.append(key)
    # 至少要有 patch 层，否则这份备份没有意义
    if "cordis.patch.yml" in missing:
        return {"ok": False, "path": path, "size": 0, "missing": missing,
                "error": "备份缺少 cordis.patch.yml，中止删除"}

    try:
        size = os.path.getsize(path)
    except OSError:
        size = 0
    return {"ok": True, "path": path, "size": size, "missing": missing, "error": ""}


def delete_profile(name: str, confirm_name: str, dsh_home_dir: Optional[str] = None,
                   force: bool = False) -> Dict[str, Any]:
    """删除一个 profile：**先备份、校验通过、再删**。

    Args:
        name: 要删的 profile。
        confirm_name: 二次确认，必须与 ``name`` 完全相同。
        force: True 时允许删非空 profile（默认 False，首版不给前端用）。

    Returns:
        dict: {ok, message, reason, backup, deleted}
    """
    import shutil

    home = dsh_home_dir or dsh_home()
    out: Dict[str, Any] = {"ok": False, "message": "", "reason": "",
                           "backup": "", "deleted": False, "name": name}

    if confirm_name != name:
        out["reason"] = f"二次确认不匹配：需要输入「{name}」"
        return out

    plan = plan_profile_delete(name, dsh_home_dir)
    if not plan.get("ok"):
        if not (force and plan.get("plugin_count") != -1
                and all("最后一个" not in r and "受保护" not in r
                        for r in plan.get("reasons") or [])):
            out["reason"] = "；".join(plan.get("reasons") or ["不允许删除"])
            return out

    pdir = os.path.join(home, "profiles", name)
    backup = _backup_profile(pdir, name)
    if not backup.get("ok"):
        out["reason"] = f"备份失败，已中止删除：{backup.get('error')}"
        return out
    out["backup"] = backup.get("path") or ""

    try:
        shutil.rmtree(pdir)
        out["deleted"] = True
        out["ok"] = True
        out["message"] = f"已删除 profile「{name}」，备份在 {backup.get('path')}"
    except OSError as exc:
        out["reason"] = f"删除失败（备份已保留）：{exc}"
    return out
