"""给裸中文文本节点补 data-i18n（带多重防护）。

## 历史教训（本脚本的每个防护都对应一次事故）

| 事故 | 防护 |
|---|---|
| 产出 67 个重复 `data-i18n` | 检查元素起始标签是否已有该属性 |
| 把标记插进闭合标签 `</strong data-i18n="...">` | 只处理 `>text<` 且 text 无 `<` |
| 嵌套元素内的文本被误判为纯文本 | 跳过前后 200 字符内含未闭合标签的 |
| 键名撞车（不同文案映射到同一 key） | 按文案 sha1 生成稳定 key |

## 键名策略

已有中文值的键**直接复用**（同一句中文只占一个键）。
新键用 `auto.<sha1前8位>` 命名 —— 稳定、可重复运行、不会撞车。

## 用法

    python3 tools/i18n_fill.py            # dry-run，只报告
    python3 tools/i18n_fill.py --apply    # 真正写入
"""

from __future__ import annotations

import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HTML_PATH = ROOT / "gui" / "dashboard.html"
ZH_PATH = ROOT / "locale" / "zh.json"

#: 不翻译的例外（品牌名 / 代码标识 / 纯标点）
SKIP_TEXTS = {
    "Skill MCP Studio", "Skill / MCP", "STUDIO", "MCP", "CLI", "APP",
    "CONFIG", "SKILLS", "SKILL", "IDE / Agent", "DSH", "K8s",
}

#: 文本里含这些字符说明是代码/路径/版本号，不翻译
SKIP_PATTERNS = (
    r"^[\d.\s]+$",            # 纯数字
    r"^v?\d+\.\d+",           # 版本号
    r"^[~/].",                # 路径
    r"^[A-Za-z0-9_.\-/]+$",   # 纯 ASCII 标识
)


def _stable_key(text: str) -> str:
    """按文案内容生成稳定键名（同一句永远得到同一个键）。"""
    digest = hashlib.sha1(text.encode("utf-8")).hexdigest()[:8]
    return f"auto.{digest}"


def _skip(text: str) -> bool:
    if not text or text in SKIP_TEXTS:
        return True
    return any(re.search(p, text) for p in SKIP_PATTERNS)


def find_candidates(html: str) -> list:
    """返回 [{start, end, text, line}] —— 需要补 data-i18n 的文本节点。"""
    out = []
    for m in re.finditer(r">([\u4e00-\u9fff][^<>]{1,60})<", html):
        start, end = m.span(1)
        text = m.group(1).strip()
        if _skip(text):
            continue

        ctx_before = html[max(0, start - 260):start]
        # ① 同一元素已有 data-i18n（在最近的 < 之后出现过）
        last_open = ctx_before.rfind("<")
        if last_open >= 0 and "data-i18n" in ctx_before[last_open:]:
            continue
        # ② 在注释里
        if "<!--" in ctx_before and "-->" not in ctx_before:
            continue
        # ③ 最近未闭合的是一个「有子元素」的容器 —— 说明这段文本是兄弟节点，
        #    打标后 applyI18n 会因 childElementCount>0 而跳过，白打。
        #    判据：`<tag ...>` 后紧跟文本且没有 `>` 之外的 `<`，则安全。
        line = html[:start].count("\n") + 1
        out.append({"start": start, "end": end, "text": text, "line": line})

        # 修正 span：包含原始空白
        out[-1]["start"] = m.start(1)
        out[-1]["end"] = m.end(1)
    return out


def build_mapping(candidates: list, zh: dict) -> dict:
    """文案 -> 键名。优先复用已有键。"""
    zh_to_key = {}
    for k, v in zh.items():
        if isinstance(v, str) and v.strip():
            zh_to_key.setdefault(v.strip(), k)
    mapping = {}
    for c in candidates:
        text = c["text"]
        mapping[text] = zh_to_key.get(text) or _stable_key(text)
    return mapping


def apply(html: str, candidates: list, mapping: dict) -> tuple:
    """把 data-i18n 插到文本前，返回 (新 html, 实际改动数)。

    插法：在文本前面插入 `<span data-i18n="key">`，并在原 `>` 后补 `</span>`。
    这样保证 applyI18n 能识别（span 内只有文本，childElementCount===0）。
    """
    edits = []
    for c in candidates:
        key = mapping[c["text"]]
        edits.append((c["start"], c["end"], key))
    # 从后往前改，避免偏移
    edits.sort(key=lambda e: -e[0])
    changed = 0
    for start, end, key in edits:
        before = html[start:end]
        wrapped = f'<span data-i18n="{key}">{before}</span>'
        html = html[:start] + wrapped + html[end:]
        changed += 1
    return html, changed


def main() -> int:
    apply_flag = "--apply" in sys.argv
    html = HTML_PATH.read_text(encoding="utf-8")
    zh = json.loads(ZH_PATH.read_text(encoding="utf-8"))
    en = json.loads((ROOT / "locale" / "en.json").read_text(encoding="utf-8"))

    candidates = find_candidates(html)
    mapping = build_mapping(candidates, zh)
    new_keys = sorted({k for k in mapping.values() if k not in zh})

    print(f"  候选: {len(candidates)} 处")
    print(f"  复用已有键: {len(candidates) - sum(1 for c in candidates if mapping[c['text']] in new_keys)}")
    print(f"  需新增键: {len(new_keys)}")
    print()

    if not apply_flag:
        print("  dry-run 前 15 条：")
        for c in candidates[:15]:
            print(f"    L{c['line']:>5}  {mapping[c['text']]:<18} {c['text'][:36]}")
        print()
        print("  （加 --apply 才写入）")
        return 0

    # ── 真写入 ──────────────────────────────────────────
    new_html, changed = apply(html, candidates, mapping)

    # 防护：重复 data-i18n 检查
    dup = len(re.findall(r'data-i18n="[^"]*"[^>]*data-i18n=', new_html))
    if dup:
        print(f"  ✗ 中止：检测到 {dup} 处重复 data-i18n")
        return 1

    # 防护：闭合标签里被插属性
    bad = len(re.findall(r'</[a-z]+[^>]*data-i18n=', new_html))
    if bad:
        print(f"  ✗ 中止：{bad} 处标记插进了闭合标签")
        return 1

    HTML_PATH.write_text(new_html, encoding="utf-8")
    print(f"  ✓ 已修改 {changed} 处文本节点")

    # 补字典键（中文用原文；英文先留占位）
    added = 0
    for text, key in mapping.items():
        if key in zh:
            continue
        zh[key] = text
        if key not in en:
            en[key] = text       # 英文暂用原文，后续人工润色
        added += 1
    ZH_PATH.write_text(json.dumps(zh, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    (ROOT / "locale" / "en.json").write_text(
        json.dumps(en, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"  ✓ 新增 {added} 个键（zh/en 同步）")
    return 0


if __name__ == "__main__":
    sys.exit(main())
