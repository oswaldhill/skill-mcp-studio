"""从源码里按函数名取出**完整的函数体**，供测试执行或断言。

## 为什么需要它

G1 域切分期间，同一类测试失败出现了 6 次以上：

    测试用 src.index("\\n}\\n", i) 或 src.index("\\nfunction ", i) 找函数边界
    → 函数被迁进 SMS.<域> 后缩进变成 4 格
    → 顶格的花括号/function 找不到了
    → 切出的代码要么截断（node 报 Unexpected end of input）
      要么一路切到文件尾（把整份脚本当成一个函数）

失败现象多种多样（SyntaxError / Illegal return statement / 断言莫名通过），
但根因只有一个：**用缩进/正则猜边界，而不是用语法结构**。

本模块按**括号配对**求真实边界，与缩进无关，因此域切分不会让它失准。

## 用法

    from _js_source import function_body, strip_comments

    fn = function_body(src, "renderEndpointStatus")   # 含 function 关键字到收尾 }
    fn = function_body(src, "async foo")              # async 函数
"""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DASHBOARD = ROOT / "gui" / "dashboard.html"


def load_source() -> str:
    """读 `gui/dashboard.html` 全文。"""
    return DASHBOARD.read_text(encoding="utf-8")


def strip_comments(code: str) -> str:
    """去掉 // 与 /* */ 注释，但**保留字符串内容**（括号计数需要它）。"""
    out = []
    i, n = 0, len(code)
    while i < n:
        c = code[i]
        nxt = code[i + 1] if i + 1 < n else ""
        if c == "/" and nxt == "/":
            while i < n and code[i] != "\n":
                i += 1
            continue
        if c == "/" and nxt == "*":
            i += 2
            while i < n - 1 and not (code[i] == "*" and code[i + 1] == "/"):
                i += 1
            i += 2
            continue
        out.append(c)
        i += 1
    return "".join(out)


def _skip_string(code: str, i: int) -> int:
    """i 指向引号；返回字符串结束后的位置（处理转义与模板串）。"""
    quote = code[i]
    i += 1
    n = len(code)
    while i < n:
        if code[i] == "\\":
            i += 2
            continue
        if code[i] == quote:
            return i + 1
        i += 1
    return i


def function_body(src: str, name: str, *, include_signature: bool = True) -> str:
    """取名为 `name` 的函数的完整源码（从 `function` 关键字到收尾 `}`）。

    `name` 可带 `async ` 前缀，用于区分同名同步/异步定义。

    找不到时抛 `AssertionError`（测试里比返回空串更有用：能直接指出改坏了什么）。
    """
    # 定义位置：`function xxx(` 且行首缩进任意（域内/顶层都能匹配）
    base = name[len("async "):] if name.startswith("async ") else name
    pat = re.compile(rf"^[ \t]*(?:async\s+)?function\s+{re.escape(base)}\s*\(",
                     re.M)
    m = pat.search(src)
    assert m, f"找不到 function {name}( —— 被改名或删除了？"

    start = m.start()
    # 跳过多余缩进，从 `function`（或 `async`）开始
    start += len(m.group(0)) - len(m.group(0).lstrip())

    # 找到参数表的收尾 ')'（跳过参数默认值里的括号）
    i = src.index("(", m.start())
    depth_p = 0
    while i < len(src):
        c = src[i]
        if c == "(":
            depth_p += 1
        elif c == ")":
            depth_p -= 1
            if depth_p == 0:
                i += 1
                break
        elif c in "\"'`":
            i = _skip_string(src, i)
            continue
        i += 1

    # 跳过空白，找函数体的 '{'
    while i < len(src) and src[i] in " \t\n":
        i += 1
    assert i < len(src) and src[i] == "{", f"function {name} 参数后不是 {{"

    # 括号配对：统一用 _scan_balanced（字符串/模板串/注释/正则都跳过）
    clean_from = i          # i 此时指向函数体开头的 '{'
    j = _scan_balanced(src, clean_from)
    depth = 0

    assert depth == 0, f"function {name} 的花括号未闭合"
    return src[start:j] if include_signature else src[clean_from:j]


def has_function(src: str, name: str) -> bool:
    """是否存在该函数定义（不关心缩进层级）。"""
    base = name[len("async "):] if name.startswith("async ") else name
    pat = re.compile(rf"^[ \t]*(?:async\s+)?function\s+{re.escape(base)}\s*\(",
                     re.M)
    return bool(pat.search(src))


def _scan_balanced(src: str, start: int) -> int:
    """从 `start`（指向 `{`）扫描，返回配对 `}` 之后的位置。

    四种"会骗过朴素计数"的结构全部跳过：
    字符串、模板串、行/块注释、**正则字面量**。

    正则字面量是最后一个补上的：`/^https?:\/\//i` 里的 `/` 曾被当成行注释
    起点，导致它后面真正的代码被跳过、括号计错 —— `openExternal` 因此被
    截成半截（345 字符而非 656）。
    """
    depth = 0
    i = start
    n = len(src)
    while i < n:
        c = src[i]

        # 字符串
        if c in "\"'":
            quote = c
            i += 1
            while i < n:
                if src[i] == "\\":
                    i += 2
                    continue
                if src[i] == quote:
                    i += 1
                    break
                i += 1
            continue

        # 模板串：必须递归处理 ${...} —— 里面可能有嵌套模板串与花括号，
        # 整段跳过会把「内层反引号」误当成外层结束（renderMergeRows 曾因此
        # 提取出 6 万字符）。
        if c == "`":
            i += 1
            while i < n:
                if src[i] == "\\":
                    i += 2
                    continue
                if src[i] == "$" and i + 1 < n and src[i + 1] == "{":
                    # ${ 后的表达式：用括号配对跳到对应的 }
                    i += 2
                    d2 = 1
                    while i < n and d2:
                        ch = src[i]
                        if ch in "\"'":
                            q = ch
                            i += 1
                            while i < n:
                                if src[i] == "\\":
                                    i += 2
                                    continue
                                if src[i] == q:
                                    i += 1
                                    break
                                i += 1
                            continue
                        if ch == "`":
                            # 嵌套模板串
                            i += 1
                            while i < n:
                                if src[i] == "\\":
                                    i += 2
                                    continue
                                if src[i] == "`":
                                    i += 1
                                    break
                                i += 1
                            continue
                        if ch == "{":
                            d2 += 1
                        elif ch == "}":
                            d2 -= 1
                            if d2 == 0:
                                i += 1
                                break
                        i += 1
                    continue
                if src[i] == "`":
                    i += 1
                    break
                i += 1
            continue

        # 行注释
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            while i < n and src[i] != "\n":
                i += 1
            continue

        # 块注释
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            i += 2
            while i < n - 1 and not (src[i] == "*" and src[i + 1] == "/"):
                i += 1
            i += 2
            continue

        # 正则字面量
        if c == "/":
            k = i - 1
            while k >= 0 and src[k] in " \t\n":
                k -= 1
            prev = src[k] if k >= 0 else ""
            starts_regex = prev == "" or prev in "=([{,:;!&|?+-*%~^<>"
            if starts_regex:
                m = i + 1
                in_class = False
                closed = False
                while m < n:
                    ch = src[m]
                    if ch == "\\":
                        m += 2
                        continue
                    if ch == "\n":
                        break
                    if ch == "[":
                        in_class = True
                    elif ch == "]":
                        in_class = False
                    elif ch == "/" and not in_class:
                        m += 1
                        while m < n and src[m].isalpha():
                            m += 1
                        closed = True
                        break
                    m += 1
                if closed:
                    i = m
                    continue
            i += 1
            continue

        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return n
