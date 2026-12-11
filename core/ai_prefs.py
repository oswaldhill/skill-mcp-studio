#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""AI 顾问的对话与偏好（2026-12-06）。

## 为什么需要「偏好」而不是纯对话历史

用户的一句「我不做 PPT」如果只存在对话历史里，下次分析时模型未必会重新读它 ——
而且历史越长越容易被截断。所以把**结论**抽成结构化的偏好清单，
每次分析都作为**强约束**注入提示词：

```
用户已明确否决：PPT（不做演示文稿）
用户已明确否决：飞书（不用 Lark 生态）
用户已明确要求：只关注本地文件处理
```

## 为什么偏好是「累积」而不是「覆盖」

对话是多轮的，用户可能先否掉 A 再否掉 B。覆盖式会让前面的信息丢失。
但累积会有序问题（用户后来又说"其实我要 A"），所以：

* `exclude` 累积（否决是累加的，很少反复）
* `include` 覆盖（需求会变，以最新为准）

## 存储位置

与 AI 配置同目录：`data/ai_prefs.json`。同样 gitignored、不进备份
（偏好是个人化的，换机重新说一遍更合理）。
"""

from __future__ import annotations

import json
import os
import stat
from pathlib import Path
from typing import Any, Dict, List, Optional

PREFS_RELPATH = ("data", "ai_prefs.json")

#: 对话历史最多保留条数。超出的丢弃最旧的 —— 偏好已经抽出来了，
#: 历史只是给用户回看的，不需要无限增长。
MAX_HISTORY = 60


def _prefs_path() -> Path:
    # 打包后写到用户数据目录（与 ai_config 同理）。
    from _bundle import data_dir
    if PREFS_RELPATH and PREFS_RELPATH[0] == "data":
        return data_dir(*PREFS_RELPATH[1:])
    return Path(__file__).resolve().parents[1].joinpath(*PREFS_RELPATH)


def load() -> Dict[str, Any]:
    """读偏好。文件不存在时返回空壳。"""
    try:
        data = json.loads(_prefs_path().read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            return _empty()
        out = _empty()
        out["exclude"] = [str(x) for x in (data.get("exclude") or []) if x]
        out["include"] = [str(x) for x in (data.get("include") or []) if x]
        out["history"] = [h for h in (data.get("history") or [])
                          if isinstance(h, dict) and h.get("role")]
        out["notes"] = str(data.get("notes") or "")
        return out
    except (OSError, json.JSONDecodeError):
        return _empty()


def _empty() -> Dict[str, Any]:
    return {"exclude": [], "include": [], "history": [], "notes": ""}


def save(prefs: Dict[str, Any]) -> Dict[str, Any]:
    """写偏好（0600）。只保留白名单字段。"""
    allowed = {"exclude", "include", "history", "notes"}
    clean = {k: v for k, v in (prefs or {}).items() if k in allowed}
    clean.setdefault("exclude", [])
    clean.setdefault("include", [])
    clean.setdefault("notes", "")
    hist = clean.get("history") or []
    clean["history"] = hist[-MAX_HISTORY:]

    path = _prefs_path()
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(clean, ensure_ascii=False, indent=2) + "\n",
                        encoding="utf-8")
        os.chmod(path, stat.S_IRUSR | stat.S_IWUSR)
    except OSError as exc:
        return {"ok": False, "reason": str(exc)}
    return {"ok": True, "prefs": clean}


#: 对话图片的存放目录（相对 data_dir）。2026-12-10
#:
#: ## 为什么不把 dataURL 直接塞进 history
#: 一张粘贴的截图压缩后约 180KB，`MAX_HISTORY` 是 60 轮。
#: 全塞进 `ai_prefs.json` 会让它涨到 10MB 级 —— 而那个文件每次
#: `load()` 都要整体读进内存、每次 `save()` 都要整体写回。
#:
#: 现在图片落在独立文件里，history 只存**文件名**（几十字节）。
#: 前端拿到文件名拼成 `data:` 或用自定义协议显示。
_IMG_SUBDIR = "ai_images"


def _img_dir() -> Path:
    """图片目录。与 ai_prefs.json 同级。"""
    from _bundle import data_dir

    d = Path(data_dir(_IMG_SUBDIR))
    try:
        d.mkdir(parents=True, exist_ok=True)
    except OSError:
        pass
    return d


def save_image(data_url: str) -> str:
    """把 dataURL 存成文件，返回文件名（history 里只存这个）。

    ## 为什么不校验图片格式
    dataURL 已经带了 `data:image/<type>;base64,` 前缀，来源是前端的
    canvas 重编码（固定输出 JPEG）。这里只校验前缀形态，不做像素级校验 ——
    真要看图得解码，代价不值。

    ## 失败返回空串
    存图失败不该让对话失败：文字照常发送与记录，只是气泡里没缩略图。
    """
    import base64 as _b64
    import hashlib as _hashlib

    s = str(data_url or "")
    if not s.startswith("data:image/") or "," not in s:
        return ""
    try:
        b64 = s.split(",", 1)[1]
        raw = _b64.b64decode(b64, validate=False)
    except Exception:  # noqa: BLE001
        return ""
    if not raw:
        return ""
    # 文件名用内容哈希：同一张图重复粘贴只落一份，不会越堆越多。
    ext = "png" if s.startswith("data:image/png") else "jpg"
    name = _hashlib.sha1(raw).hexdigest()[:20] + "." + ext
    path = _img_dir() / name
    if not path.is_file():
        try:
            path.write_bytes(raw)
        except OSError:
            return ""
    return name


def read_image_data_url(name: str) -> str:
    """按文件名读回 dataURL，供前端渲染历史缩略图。"""
    import base64 as _b64

    n = str(name or "")
    # 只接受「20 位十六进制 + .png/.jpg」，挡住 `../` 之类的路径穿越。
    import re as _re
    if not _re.fullmatch(r"[0-9a-f]{20}\.(?:png|jpg)", n):
        return ""
    path = _img_dir() / n
    try:
        raw = path.read_bytes()
    except OSError:
        return ""
    mime = "image/png" if n.endswith(".png") else "image/jpeg"
    return f"data:{mime};base64,{_b64.b64encode(raw).decode()}"


#: 历史条目里允许携带的「结构化附加字段」（2026-12-11）。
#:
#: ## 为什么需要
#: 顾问页原来有 14 个内存变量（`ADVISOR_RUN` / `ADVISOR_PENDING_TOOL_UI` /
#: `ADVISOR_LAST_ERROR` …），只有 `history` 是持久化的。结果是：
#:
#: · 工具调用结果只挂在**内存**的 history 对象上，从未写回磁盘
#: · 待确认卡、错误、分析结果全在内存，重启即丢
#:
#: 用户的原话：「确保所有的内容都是一个完整的信息流，有上下关系，
#: 有提交和显示的关系」—— 断点就在这里。
#:
#: ## 设计
#: **时间线是唯一数据源**。一条 AI 回复携带它这一轮发生的全部事情：
#: 文字、思考、用量、引用图片、工具调用、待确认操作、失败原因。
#: 前端只负责渲染，不再维护第二份状态。
_EXTRA_FIELDS = (
    "tools",      # 本轮的 CLI 工具调用（含结果）
    "pending",    # 模型提议、等用户确认的破坏性操作
    "error",      # 本轮失败原因
    "advice",     # 推荐结果（原 ADVISOR_RUN.advise）
    "organize",   # 整理结果（原 ADVISOR_RUN.organize）
)


def add_turn(role: str, text: str, at: str = "",
             reasoning: str = "", tokens: Optional[Dict[str, Any]] = None,
             images: Optional[List[str]] = None,
             extra: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    """追加一轮对话。

    `at` 是 ISO8601 时间戳。聊天界面要给用户看「什么时候说的」，
    但**不显示绝对时间**（同一天只显示时分），所以存全量、展示时再裁。

    `extra` 携带结构化附加字段（工具结果 / 待确认 / 错误 / 分析结果），
    见 `_EXTRA_FIELDS`。这些字段随消息一起落盘，刷新后仍能完整重建时间线。
    """
    import time as _time
    prefs = load()
    entry: Dict[str, Any] = {
        "role": str(role),
        "text": str(text),
        **({"at": at} if at else {"at": _time.strftime("%Y-%m-%dT%H:%M:%S")}),
    }
    # 思考过程与用量随消息一起存 —— 刷新后仍能看到「刚才它想了什么、花了多少」
    if reasoning:
        entry["reasoning"] = str(reasoning)
    if tokens:
        entry["tokens"] = dict(tokens)
    # 结构化附加字段（2026-12-11）：工具结果 / 待确认 / 错误 / 分析结果。
    # 白名单过滤 —— 不接受任意键，避免前端把内部状态写进历史。
    if extra:
        for k in _EXTRA_FIELDS:
            if k in extra and extra[k] not in (None, "", [], {}):
                entry[k] = extra[k]
    # 图片（2026-12-10）：存文件名，不存 dataURL —— 见 `_IMG_SUBDIR` 注释。
    if images:
        names = []
        for url in images:
            n = save_image(url)
            if n:
                names.append(n)
        if names:
            entry["images"] = names
    # 去重（2026-12-07）：连续两条完全相同的用户消息只保留一条。
    #
    # ## 为什么需要在后端兜底
    # 前端加了防重复提交，但历史可能已被污染（实测出现过两条一模一样的
    # 用户消息，第二条没有对应的 AI 回复）。前端标志只能挡住并发，
    # 挡不住「失败后用户重新发送同一句话」—— 那种情况用户确实想重试。
    # ## 判据
    # 只对**相邻**且 role 相同、text 完全相同的条目去重。
    # 保留**新的**（覆盖旧的）：重试时用户期望的是最新这次的时间戳。
    hist = prefs.get("history") or []
    if hist:
        last = hist[-1]
        if (str(last.get("role")) == entry["role"]
                and str(last.get("text")).strip() == entry["text"].strip()):
            hist[-1] = entry
            prefs["history"] = hist
            return save(prefs)

    prefs["history"].append(entry)
    return save(prefs)


def set_constraints(exclude: List[str], include: List[str]) -> Dict[str, Any]:
    """设定否决 / 要求清单。

    ## 为什么 exclude 是合并、include 是替换

    否决是累加的（「不要 PPT」+「不要飞书」= 两个都不要），
    需求会变（「我要 xlsx」之后改成「还是要 docx 吧」）——
    所以 exclude 并集去重，include 直接覆盖。
    """
    prefs = load()
    merged = list(dict.fromkeys(list(prefs.get("exclude") or []) + list(exclude or [])))
    prefs["exclude"] = merged
    if include:
        prefs["include"] = list(dict.fromkeys([str(x) for x in include]))
    return save(prefs)


def constraint_block() -> str:
    """渲染成提示词片段。没有偏好时返回空串。"""
    prefs = load()
    exc = prefs.get("exclude") or []
    inc = prefs.get("include") or []
    notes = prefs.get("notes") or ""
    if not (exc or inc or notes):
        return ""
    lines = ["## 用户已确认的偏好（必须遵守，不得推翻）"]
    if exc:
        lines.append("**否决（不要再推荐这些领域或包）**：" + "、".join(exc))
    if inc:
        lines.append("**明确要求**：" + "、".join(inc))
    if notes:
        lines.append("**其他说明**：" + notes)
    lines.append("建议里**不得**再出现被否决的包；若某个否决让原本的缺口",
                 )
    return "\n".join(lines[:-1]) + "\n建议里不得再出现被否决的包；若否决导致原本的缺口无法填补，直接说明「按你的要求不做」。"


def attach_extra(key: str, value: Any) -> Dict[str, Any]:
    """给**最后一条 assistant** 补一个结构化字段（2026-12-11）。

    ## 为什么需要独立接口
    前端拿到分析结果（`--ai-advise` / `--ai-organize`）时，
    `--ai-feedback` 那一轮已经结束、历史已经写完了。要让结果跟着
    那条 AI 回复走，只能**追加修改**最后一条。

    ## 为什么不让前端提交整份历史
    那会把并发写变成「读-改-写」，两次操作并发时后写者覆盖前者。
    这里只改一个字段，且在同一个 `save()` 里完成。

    ## 白名单
    只接受 `_EXTRA_FIELDS` 里的键 —— 不接受任意字段名，
    避免前端把内部状态写进用户历史。
    """
    k = str(key or "").strip()
    if k not in _EXTRA_FIELDS:
        return {"ok": False, "reason": f"不支持的字段 {k!r}",
                "allowed": list(_EXTRA_FIELDS)}
    prefs = load()
    hist = prefs.get("history") or []
    for i in range(len(hist) - 1, -1, -1):
        if str(hist[i].get("role")) == "assistant":
            hist[i][k] = value
            prefs["history"] = hist
            save(prefs)
            return {"ok": True, "updated": i, "key": k}
    return {"ok": False, "reason": "历史里没有 assistant 条目"}


def clear_extra(key: str) -> Dict[str, Any]:
    """把所有历史条目里的某个结构化字段删掉（2026-12-11）。

    ## 场景
    用户点了「执行」确认卡上的破坏性操作。执行完成后，那张卡必须消失 ——
    否则一直挂在那里，用户「没办法去掉这个提示」。

    ## 为什么清全部而不是只清一条
    `pending` 语义是「等你决定的下一件事」。一旦执行过，
    之前所有未处理的提议都过期了（它们是同一批操作的重述）。
    留着任何一条都会让确认卡反复出现。

    ## 白名单
    只接受 `_EXTRA_FIELDS`，不能删 role / text / at 这类基础字段。
    """
    k = str(key or "").strip()
    if k not in _EXTRA_FIELDS:
        return {"ok": False, "reason": f"不支持的字段 {k!r}",
                "allowed": list(_EXTRA_FIELDS)}
    prefs = load()
    hist = prefs.get("history") or []
    n = 0
    for h in hist:
        if k in h:
            del h[k]
            n += 1
    if n:
        prefs["history"] = hist
        save(prefs)
    return {"ok": True, "cleared": n, "key": k}


def digest() -> Dict[str, Any]:
    """给设置/顾问页看的摘要（历史最多回 60 条）。

    ## 图片怎么传（2026-12-10）

    history 里存的是**文件名**（`data/ai_images/<hash>.jpg`），不存
    dataURL —— 一张压缩后的截图约 180KB，60 轮全塞进去会把
    `ai_prefs.json` 撑到 10MB 级，而那个文件每次 load/save 都是整体读写。

    这里把文件名展开成 dataURL 交给前端直接塞 `<img src>`。
    **不用自定义协议**：CSP 是 `img-src 'self' data:`，`ai-image://`
    会被拦；为了一个缩略图去放宽 CSP 不值当。

    **体积控制**：只展开最近 10 条消息里的图。更早的滚出视野后不再需要
    缩略图，`images` 置空、保留 `has_images` 计数供界面提示。
    """
    prefs = load()
    hist = [dict(x) for x in (prefs.get("history") or [])[-60:]]
    cutoff = len(hist) - 10
    for i, h in enumerate(hist):
        names = h.get("images") or []
        if not names:
            continue
        if i < cutoff:
            h["images"] = []
            h["has_images"] = len(names)
            continue
        h["images"] = [u for u in (read_image_data_url(n) for n in names) if u]
    return {
        "exclude": prefs.get("exclude") or [],
        "include": prefs.get("include") or [],
        "notes": prefs.get("notes") or "",
        # 聊天界面要完整历史，不只 10 条（截断会让用户以为消息丢了）
        "history": hist,
        "history_count": len(prefs.get("history") or []),
    }
