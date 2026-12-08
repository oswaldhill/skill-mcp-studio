"""界面多语言：语言包加载、校验与切换。

## 设计

| 位置 | 作用 |
|---|---|
| `locale/zh.json` | **基准语言**。其余语言包缺键时一律回退到这里 |
| `locale/en.json` | 内置英文 |
| `data/locales/*.json` | **自定义语言包**（用户自己放的，不进仓库） |

## 为什么中文是基准

界面原文全是中文，`zh.json` 就是「原文的键名映射」。这样：

* 英文包缺某个键时，界面显示中文而不是 `nav.overview` 这样的裸键名
* 新增文案时只需先在 `zh.json` 登记，翻译可以滞后

## 回退链

```
请求的语言 → zh
```

**不做多级回退**（如 `en-GB → en → zh`）：本项目只有少量语言包，
多级回退会让「为什么这里显示中文、那里显示英文」变得难以解释。
真要支持地区变体，让用户直接放一个 `en-GB.json` 覆盖即可。

## 自定义语言包

`data/locales/<code>.json` 里放什么就覆盖什么 —— 可以只写几个键，
其余自动回退中文。这让「我只想改几个术语」这种需求无需复制整份字典。
"""

from __future__ import annotations

import json
import os
import re
from typing import Any, Dict, List, Optional

#: 基准语言。任何缺键都回退到它。
BASE_LANG = "zh"

#: 语言代码白名单：字母开头，允许字母数字与连字符（`en`、`en-GB`、`zh-Hant`）。
_LANG_RE = re.compile(r"^[A-Za-z][A-Za-z0-9-]{0,23}$")

_ROLE_KEYS = ("_meta",)


def _root() -> str:
    return os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def builtin_dir() -> str:
    """内置语言包目录。

    打包后它随 App 一起解包到 `_MEIPASS`（只读），必须走 `resource_path`；
    源码运行时会解析回项目根目录，行为不变。
    """
    from _bundle import resource_path
    return str(resource_path("locale"))


def custom_dir() -> str:
    """用户自定义语言包目录（可写，打包后落在用户数据目录）。"""
    from _bundle import data_dir
    return str(data_dir("locales"))


class LocaleError(ValueError):
    pass


def _read_json(path: str) -> Optional[Dict[str, Any]]:
    """读一个语言包。任何问题都返回 None（语言包坏了不该让界面起不来）。"""
    try:
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError):
        return None
    if not isinstance(data, dict):
        return None
    # `_meta` 是对象（语言名等元信息），单独保留；其余只收字符串 ——
    # 语言包是纯文本映射，混入对象会让前端渲染出 [object Object]。
    out: Dict[str, Any] = {}
    for k, v in data.items():
        if k == "_meta":
            if isinstance(v, dict):
                out[k] = v
        elif isinstance(v, str) and not k.startswith("_"):
            out[k] = v
    return out


def _meta_of(data: Dict[str, Any]) -> Dict[str, Any]:
    meta = data.get("_meta")
    return meta if isinstance(meta, dict) else {}


def _builtin_langs() -> List[str]:
    d = builtin_dir()
    if not os.path.isdir(d):
        return []
    out = []
    for name in sorted(os.listdir(d)):
        if not name.endswith(".json"):
            continue
        code = name[:-5]
        if _LANG_RE.match(code):
            out.append(code)
    return out


def _custom_langs() -> List[str]:
    d = custom_dir()
    if not os.path.isdir(d):
        return []
    out = []
    for name in sorted(os.listdir(d)):
        if not name.endswith(".json"):
            continue
        code = name[:-5]
        if _LANG_RE.match(code):
            out.append(code)
    return out


def validate_code(code: str) -> str:
    """校验语言代码。用于所有对外入口，防目录穿越。"""
    c = str(code or "").strip()
    if not _LANG_RE.match(c):
        raise LocaleError(f"非法语言代码：{code!r}")
    return c


def list_languages() -> Dict[str, Any]:
    """列出可用语言。自定义包与内置包同名时，自定义优先（可覆盖内置翻译）。"""
    seen: Dict[str, Dict[str, Any]] = {}
    for code in _builtin_langs():
        data = _read_json(os.path.join(builtin_dir(), f"{code}.json")) or {}
        meta = _meta_of(data)
        seen[code] = {
            "code": code,
            "name": str(meta.get("name") or code),
            "origin": "builtin",
            "keys": len([k for k in data if k not in _ROLE_KEYS]),
        }
    for code in _custom_langs():
        data = _read_json(os.path.join(custom_dir(), f"{code}.json")) or {}
        meta = _meta_of(data)
        seen[code] = {
            "code": code,
            "name": str(meta.get("name") or code),
            "origin": "custom",
            "keys": len([k for k in data if k not in _ROLE_KEYS]),
        }
    return {
        "base": BASE_LANG,
        "languages": [seen[k] for k in sorted(seen, key=lambda x: (x != BASE_LANG, x))],
        "custom_dir": custom_dir(),
    }


def load_messages(code: str) -> Dict[str, Any]:
    """读一个语言包。自定义包覆盖内置包的同名条目。"""
    c = validate_code(code)
    merged: Dict[str, Any] = {}
    builtin = _read_json(os.path.join(builtin_dir(), f"{c}.json"))
    if builtin:
        merged.update(builtin)
    custom = _read_json(os.path.join(custom_dir(), f"{c}.json"))
    if custom:
        merged.update(custom)
    return merged


def _fmt(text: str, params: Optional[Dict[str, Any]]) -> str:
    """把 `{n}` / `{name}` 这类占位符替换掉。

    ## 为什么不用 str.format
    文案里可能有花括号（如 JSON 示例），`str.format` 会把它当占位符而抛错。
    这里只替换**已知参数**，未知占位符原样保留 —— 缺参数时看到 `{n}` 比
    整个界面报错好。
    """
    if not params:
        return text
    out = text
    for key, value in params.items():
        out = out.replace("{" + str(key) + "}", str(value))
    return out


def bundle(code: str) -> Dict[str, Any]:
    """给前端的完整字典：**基准语言 + 目标语言**合并后的结果。

    ## 为什么在后端合并，而不是前端各拿一份自己回退
    前端做回退时，任何一个键拼错都会静默显示裸键名（`nav.overvew`），
    很难发现。后端合并后前端只查一张表，缺键就是缺键 —— 能被测试逮住。
    """
    c = validate_code(code)
    base = load_messages(BASE_LANG)
    target = load_messages(c) if c != BASE_LANG else {}
    merged = dict(base)
    merged.update(target)
    merged.pop("_meta", None)
    return {
        "code": c,
        "base": BASE_LANG,
        "messages": merged,
        # 明确报出「哪些键在目标语言里缺」—— 前端可用它提示翻译不完整，
        # 也让「新增文案忘了翻译」在测试里暴露。
        "missing": sorted(k for k in base
                          if k not in _ROLE_KEYS and k not in target),
    }


def read_setting(config: Dict[str, Any]) -> str:
    """从 config 读当前语言，缺省基准语言。"""
    settings = (config or {}).get("settings")
    if not isinstance(settings, dict):
        return BASE_LANG
    lang = str(settings.get("language") or "").strip()
    if not lang:
        return BASE_LANG
    try:
        return validate_code(lang)
    except LocaleError:
        return BASE_LANG


def set_language(config: Dict[str, Any], code: str) -> Dict[str, Any]:
    """在 config 里设置语言（原地修改），返回结果描述。

    不落盘 —— 由调用方决定用什么通道写（`--set-language` 走 atomic_write）。
    """
    c = validate_code(code)
    available = {x["code"] for x in list_languages()["languages"]}
    if c not in available:
        raise LocaleError(f"未知语言：{c}（可用：{', '.join(sorted(available))}）")
    settings = config.setdefault("settings", {})
    if not isinstance(settings, dict):
        settings = {}
        config["settings"] = settings
    settings["language"] = c
    return {"language": c}


#: 模板里的 `_help` 说明（导入时忽略以下划线开头的键）
TEMPLATE_HELP = {
    "_meta": {
        "name": "Your language name",
        "code": "xx",
        "note": "Missing keys fall back to the baseline language (zh).",
    },
    "_help": {
        "how": "Copy locale/zh.json, rename the file to <code>.json, "
               "then translate the values. Keys must not be changed.",
        "place": "Put the file in data/locales/ (listed by --list-languages).",
        "fallback": "Any key you omit falls back to the baseline language.",
        "keys": "Keys starting with an underscore (_meta / _help) are ignored.",
    },
}


def template(code: str = "xx") -> Dict[str, Any]:
    """导出一个可翻译的 JSON 模板。

    ## 为什么不是直接复制 zh.json

    直接复制会让用户以为「必须翻完 298 个键」。模板里带上 `_help` 明确
    说明：**可以只翻想翻的键，其余回退基准语言**。

    ## 占位符保留原样
    `{n}` / `{total}` 这类占位符是代码里替换用的，翻译时必须原样保留。
    模板里不剥离它们 —— 剥离后再拼回去容易错位。
    """
    c = validate_code(code)
    base = load_messages(BASE_LANG)
    out: Dict[str, Any] = {}
    out["_meta"] = {
        "name": f"Your language ({c})",
        "code": c,
        "note": "Missing keys fall back to the baseline language (zh). "
                "Do not translate {placeholders}.",
    }
    out["_help"] = TEMPLATE_HELP["_help"]
    for k in sorted(base):
        if k.startswith("_"):
            continue
        out[k] = base[k]
    return out


def import_pack(code: str, data: Any, *, overwrite: bool = False) -> Dict[str, Any]:
    """导入一个第三方语言包到 `data/locales/<code>.json`。

    ## 校验（缺一不可）

    1. `code` 必须是合法语言标识（防目录穿越）
    2. 顶层必须是对象，值必须是字符串（否则前端渲染出 `[object Object]`）
    3. **键必须存在于基准语言** —— 未知键会被忽略并报出，因为拼错的键
       永远查不到，静默接受等于让用户以为翻译生效了
    4. 已存在同名包时默认**拒绝覆盖**（覆盖会丢掉用户已有的翻译）

    ## 返回

    `accepted` / `ignored`（未知键）/ `overwritten` 三项计数，
    让调用方能如实告诉用户「哪些键没生效」。
    """
    c = validate_code(code)
    if not isinstance(data, dict):
        raise LocaleError("语言包必须是 JSON 对象")

    base = load_messages(BASE_LANG)
    base_keys = {k for k in base if not k.startswith("_")}

    path = os.path.join(custom_dir(), f"{c}.json")
    existed = os.path.isfile(path)
    if existed and not overwrite:
        raise LocaleError(
            f"{c} 已存在于 data/locales/（加 --overwrite 才会覆盖）")

    clean: Dict[str, str] = {}
    ignored: List[str] = []
    for k, v in data.items():
        if str(k).startswith("_"):
            continue
        if not isinstance(v, str):
            ignored.append(str(k))
            continue
        if k not in base_keys:
            ignored.append(str(k))
            continue
        clean[k] = v

    if not clean:
        raise LocaleError("语言包里没有任何可用的键（键名须与 locale/zh.json 一致）")

    # `_meta` 保留（语言显示名）
    meta = data.get("_meta")
    payload: Dict[str, Any] = {}
    if isinstance(meta, dict):
        payload["_meta"] = {k: str(v) for k, v in meta.items()
                            if k in ("name", "code", "note")}
    payload.update(clean)

    os.makedirs(custom_dir(), exist_ok=True)
    try:
        from file_atomic import atomic_write
        atomic_write(path, json.dumps(payload, ensure_ascii=False, indent=2) + "\n",
                     0o644)
    except (OSError, ImportError) as exc:
        raise LocaleError(f"写入失败：{exc}") from exc

    return {
        "code": c,
        "path": path,
        "accepted": len(clean),
        "ignored": ignored[:20],
        "ignored_count": len(ignored),
        "overwritten": existed,
        "total_keys": len(base_keys),
    }
