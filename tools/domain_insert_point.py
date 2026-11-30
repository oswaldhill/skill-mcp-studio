#!/usr/bin/env python3
"""查询 `SMS.<域>` 的**安全插入点**，避免把新代码写到 `return {` 内部。

## 为什么需要它

G1 域切分时反复踩同一个坑：想给某个域加函数，就找一个「看起来像域内」的
字符串当锚点，结果选中的那行在 `return { … }` 对象字面量**内部**，
新代码掉进对象里 → `SyntaxError: Unexpected identifier 'xxx'`。

实测两次（批次 9 用 `cliErrDetail, cliFailLines, …`、批次 11 用
`_typeColor, dotFor, TYPE_COLORS,`），两次都恰好是 `return {` 内的属性行。

`node --check` 能抓到错误，但那时已经写坏了、要回退重写。本工具把这一步
提前：**告诉你该插在哪一行，以及为什么那行是安全的**。

## 判据

一个插入点安全，必须同时满足：

1. 在域 IIFE 体内（`const <域> = (() => {` 与对应 `})();` 之间）
2. 在 `return {` **之前**（return 之后的都是对象属性）
3. 不在任何字符串 / 模板串 / 注释里（用与其它工具一致的简易扫描）
4. 不是另一个函数的体内（插在函数中间会破坏它）

满足 1-3 的最靠后一行，就是推荐插入点 —— 它紧邻 `return {`，
新函数在域内可见（函数声明提升），且不会落进对象。

## 用法

    python3 tools/domain_insert_point.py                  # 列出全部域
    python3 tools/domain_insert_point.py --domain ui      # 只看一个域
    python3 tools/domain_insert_point.py --domain ui --json
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DASHBOARD = ROOT / "gui" / "dashboard.html"


def _script_body(src: str) -> tuple[str, int]:
    """返回 (script 内文, 该内文首行在整文件中的行号偏移)。"""
    start = src.index("<script>") + len("<script>")
    end = src.index("</script>")
    offset = src[:start].count("\n")
    return src[start:end], offset


def _find_brace_close(lines: list[str], start: int,
                      open_ch: str = "{", close_ch: str = "}",
                      limit: int | None = None) -> int:
    """从 start 行起做括号配对，返回闭合行号（0-based）。

    `limit` 给上界（含）：超出即视为未闭合，返回 limit。
    """
    stop = len(lines) if limit is None else min(limit + 1, len(lines))
    depth = 0
    for i in range(start, stop):
        code = _strip_line(lines[i])
        depth += code.count(open_ch) - code.count(close_ch)
        if depth == 0 and i > start:
            return i
    # 未在 limit 内闭合：返回 limit，避免把后续域算进来
    return limit if limit is not None else len(lines) - 1


def _strip_line(line: str) -> str:
    """去掉行尾注释与字符串内容，避免括号计数被它们干扰。"""
    s = re.sub(r'//.*$', '', line)
    s = re.sub(r'"(?:[^"\\]|\\.)*"', '""', s)
    s = re.sub(r"'(?:[^'\\]|\\.)*'", "''", s)
    s = re.sub(r'`(?:[^`\\]|\\.)*`', '``', s)
    return s


def analyze(src: str) -> dict:
    body, offset = _script_body(src)
    lines = body.split("\n")

    # 先收集所有域起始行，供「不越过下一个域」的边界约束。
    # 没有这个约束时，括号配对会跨过后续域的 `const x = (() => {`，
    # 把整段算进当前域 —— 实测让 notice 的域止从 L3565 错算成 L3731。
    starts: list[tuple[int, str]] = []
    for i, line in enumerate(lines):
        m = re.match(r"^  const ([\w$]+) = \(\(\) => \{$", line.rstrip())
        if m:
            starts.append((i, m.group(1)))

    domains: dict[str, dict] = {}
    for idx, (i, name) in enumerate(starts):
        limit = starts[idx + 1][0] - 1 if idx + 1 < len(starts) else len(lines) - 1
        end = _find_brace_close(lines, i, limit=limit)

        # 找本域**域级**的多行 `return {`：缩进必须恰好 4 格。
        # 用 \s+ 会匹配到函数体内更深的 return（如 mcp 域里 mcpResultToTask
        # 内部的 `return {` 缩进 10 格），那会把插入点算到函数体中间。
        # 域级 return：缩进恰好 4 格，且以 `return {` 开头（可能同行就带内容，
        # 如 mcp 域写成 `return { a, b,` + 折行）。用 `\s+` 会匹配到函数体内
        # 更深缩进的 return；只匹配 `return {$` 又会漏掉同行带内容的写法。
        ret = None
        for k in range(i + 1, end + 1):
            if re.match(r"^ {4}return \{", lines[k]):
                ret = k
                break
        if ret is None:
            ret = end
        # return 对象可能跨多行。插入点必须落在**整个 return 块之前**，
        # 否则会掉进对象属性里。
        ret_end = ret
        depth = 0
        for k in range(ret, end + 1):
            code = _strip_line(lines[k])
            depth += code.count("{") - code.count("}")
            if depth == 0:
                ret_end = k
                break

        # 候选插入点：域体内、return 之前，最后一个非空非注释行
        cand = None
        for k in range(ret - 1, i, -1):  # 以 return 起始行为界，不含 return 块
            s = lines[k].strip()
            if not s or s.startswith("//") or s.startswith("*") or s.startswith("/*"):
                continue
            if s.startswith("return"):
                continue
            cand = k
            break

        # 自校验：插入点向下跳过空行后，必须是 return 开头。
        # 否则说明插入点落在了函数体或对象内部 —— 那正是 G1 期间踩过两次的坑。
        probe = cand
        while probe is not None and probe + 1 <= end and not lines[probe + 1].strip():
            probe += 1
        next_stmt = lines[probe + 1].strip() if probe is not None and probe + 1 <= end else ""
        insert_safe = bool(next_stmt.startswith("return {"))

        domains[name] = {
            "start_line": i + 1 + offset,
            "return_line": ret + 1 + offset,
            "return_end_line": ret_end + 1 + offset,
            "end_line": end + 1 + offset,
            "insert_after_line": (cand + 1 + offset) if cand is not None else None,
            "insert_after_text": lines[cand].rstrip() if cand is not None else None,
            "function_count": len(re.findall(r"\bfunction ([\w$]+)\(",
                                            "\n".join(lines[i:end + 1]))),
            "insert_safe": insert_safe,
            "next_statement": next_stmt[:60],
        }
    return domains


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--domain", default=None, help="只看某个域")
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args(argv)

    if not DASHBOARD.exists():
        print(f"✗ 找不到 {DASHBOARD}", file=sys.stderr)
        return 2

    domains = analyze(DASHBOARD.read_text(encoding="utf-8"))
    if args.domain:
        if args.domain not in domains:
            print(f"✗ 没有域 {args.domain}；可用：{', '.join(sorted(domains))}", file=sys.stderr)
            return 1
        domains = {args.domain: domains[args.domain]}

    if args.json:
        print(json.dumps(domains, ensure_ascii=False, indent=2))
        return 0

    if not domains:
        print("  （未找到任何 SMS.<域>）")
        return 0

    print(f"  {'域':<14}{'函数':>4}  {'域起':>6} {'return':>7} {'域止':>6}   安全插入点（在该行之后）")
    print("  " + "-" * 96)
    unsafe = 0
    for name, d in domains.items():
        ins = d["insert_after_line"]
        txt = (d["insert_after_text"] or "").strip()[:38]
        flag = "" if d.get("insert_safe") else "  ⚠ 不安全"
        if not d.get("insert_safe"):
            unsafe += 1
        print(f"  SMS.{name:<10}{d['function_count']:>4}  "
              f"L{d['start_line']:>5} L{d['return_line']:>6} L{d['end_line']:>5}   "
              f"{('L' + str(ins) + '  ' + txt) if ins else '（无可用点）'}{flag}")

    if unsafe:
        print(f"\n  ⚠ {unsafe} 个域的插入点未通过自校验（其后不是 return），"
              "请勿直接使用，先检查该域结构。")

    print()
    print("  为什么必须插在 return { 之前：")
    print("    return 之后的每一行都是**对象属性**，新函数写在那里会变成")
    print("    `SyntaxError: Unexpected identifier`（G1 期间实测两次）。")
    print("    函数声明有提升，所以插在域内任意位置都能被同域其它函数看到；")
    print("    选最靠后的一行只是为了让「新增」与「导出列表」相邻，便于阅读。")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
