#!/usr/bin/env python3
"""统计 GUI 的顶层 JS 符号，并检测同名覆盖。

## 为什么需要它

G1 的目标是把 150 个顶层函数与 80 个顶层变量收进 `SMS.*` 命名空间。
这类重构的验收**不能靠人眼** —— 「迁完了吗」必须有一个可复现的数字。

更关键的是**同名覆盖**：同一作用域里两个同名 `function`，后者静默覆盖前者，
功能不生效但测试仍可能全绿。项目已因此吃过一次事故（commit `c7b4309`：
两个同名测试类，3 个用例从未执行而本地与 CI 一直显示绿灯）。
本脚本把这类问题变成可自动比对的数字。

## 判定口径

- **顶层**：`<script>` 内缩进为 0 的 `function` / `let` / `const` / `var`
- **同名覆盖**：`function` 声明（含嵌套）中同名出现 >1 次，
  且**不在不同作用域**（本脚本按缩进粗判：同缩进层视为同层）
- 允许的顶层例外：`SMS` 本体，以及显式解构（`const { $, escapeHtml } = SMS.dom;`）

## 用法

    python3 tools/check_top_level_symbols.py
    python3 tools/check_top_level_symbols.py --json     # 机读
    python3 tools/check_top_level_symbols.py --budget   # 与 G1 计划的目标比对，超标即非零退出
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DASHBOARD = ROOT / "gui" / "dashboard.html"

# G1 完成定义（见 docs/reviews/G1-实施计划-JS命名空间化.md §八）
BUDGET = {
    "top_level_functions": 0,   # 除 SMS 外不允许顶层函数
    "top_level_variables": 2,   # 只允许显式解构（$ / escapeHtml）
    "duplicate_functions": 0,   # 不允许同名覆盖
}

# 允许的顶层例外（G1 迁移期间的垫片，批次 8 统一收敛为显式解构）。
#
# 为什么允许：这批符号被 817 处调用点引用，一次性替换是「失败静默」的高危操作。
# 垫片让「结构搬迁」与「引用改写」解耦，可分批验证 —— 这是从 S2 的失败里学的。
# 批次 8 会把它们收敛为 `const { $, escapeHtml } = SMS.dom;` 两行显式解构，
# 届时本清单收缩到 {SMS}，并由 test_js_namespace_budget.py 锁定。
# 命名空间本体（不是垫片，单独计数）
SMS_ROOT = "SMS"

ALLOWED_TOP_LEVEL = {
    SMS_ROOT,
    # ── 批次 1 垫片（L0）──
    "$", "escapeHtml", "stripAnsi", "loadStore", "saveStore",
    # ── 批次 2 垫片（L1 函数）──
    # 函数体已迁入 SMS.ui 闭包，顶层只留同名别名；调用点 340+ 处零改动。
    # 批次 8 收敛为 SMS.ui.xxx 直接调用后删除。
    "showBanner", "mountModal", "closeModal", "modalNotice", "confirmModal",
    "cliErrDetail", "cliFailLines", "setBusyProgress", "hideBusy",
}


def _script_body(src: str) -> str:
    start = src.index("<script>") + len("<script>")
    end = src.index("</script>")
    return src[start:end]


def _strip_whole_file_iife(body: str) -> tuple[str, bool]:
    """若整个 script 被一个 IIFE 包裹，返回其内部内容。

    G1 的最终收敛形态是把全部代码包进 `(function () { ... })();` —— 此时
    顶层（真正意义上的全局）已经零污染，但脚本内部的函数仍写作缩进 0。
    若不剥壳，统计会把它们误算成顶层符号。

    只认**包裹整个脚本**的那一层（开头 `(function () {`、结尾 `})();`），
    不做嵌套推断 —— 避免把内部的 IIFE 误当成外壳。
    """
    import re as _re
    stripped = body.strip()
    # 允许 "use strict"; 与前导块注释出现在包裹之前
    prefix = ""
    while True:
        m = _re.match(r'\s*("use strict";|/\*.*?\*/)\s*', stripped, _re.S)
        if not m:
            break
        prefix += stripped[:m.end()]
        stripped = stripped[m.end():]
    if not stripped.startswith("(function () {"):
        return body, False
    inner = stripped[len("(function () {"):].rstrip()
    if not inner.endswith("})();"):
        return body, False
    inner = inner[:-len("})();")]

    # 把 "use strict" 留在内部（它作用于被包裹的代码）
    return prefix + inner, True


def collect(src: str) -> dict:
    body = _script_body(src)
    body, wrapped = _strip_whole_file_iife(body)

    if wrapped:
        # 整个脚本已在一个 IIFE 内 ⟹ **真正的全局作用域零污染**。
        # 此时不复述 IIFE 内部有多少函数/变量（那是实现细节），
        # 顶层计数一律为 0；同名覆盖仍要查内部（那是真实缺陷类型）。
        inner_dups = _find_duplicate_functions(body.split("\n"))
        return {
            "whole_file_iife": True,
            "top_level_functions": [],
            "top_level_variables": [],
            "padding_aliases": [],
            "destructured": [],
            "duplicate_functions": inner_dups,
            "counts": {
                "top_level_functions": 0,
                "top_level_variables": 0,
                "padding_aliases": 0,
                "duplicate_functions": len(inner_dups),
            },
        }

    lines = body.split("\n")

    top_funcs: list[str] = []
    top_vars: list[str] = []
    destructured: list[str] = []
    padding: list[str] = []      # 迁移垫片（已登记的例外）

    for line in lines:
        if not line or line[0].isspace():
            continue                      # 只看缩进 0 的行
        m = re.match(r"(?:async\s+)?function\s+([A-Za-z_$][\w$]*)\s*\(", line)
        if m:
            top_funcs.append(m.group(1))
            continue
        m = re.match(r"(?:let|const|var)\s+([A-Za-z_$][\w$]*)\s*=(.*)$", line)
        if m:
            name, rhs = m.group(1), m.group(2)
            if name == SMS_ROOT:
                continue                   # 命名空间本体，不计入任何一侧
            # 垫片的判据是「赋值为 SMS.<域>.<名字>」，**不是**「名字在白名单里」。
            # 后者会把迁移前的原始定义（如 `const $ = (id) => ...`）误判成垫片，
            # 导致对一个尚未迁移的仓库报出偏小的顶层计数。
            is_shim = bool(re.match(r"\s*SMS\.\w+\.", rhs))
            if is_shim and name in ALLOWED_TOP_LEVEL:
                padding.append(name)
            elif name in ALLOWED_TOP_LEVEL and not is_shim:
                # 白名单里但形态是原始定义：它仍是真正的顶层符号
                top_vars.append(name)
            else:
                top_vars.append(name)
            continue
        # const { a, b } = SMS.xxx;   ← 显式解构，记为允许项
        m = re.match(r"(?:let|const|var)\s+\{([^}]*)\}\s*=", line)
        if m:
            for name in m.group(1).split(","):
                name = name.split(":")[-1].strip()
                if name:
                    destructured.append(name)

    dup = _find_duplicate_functions(lines)

    return {
        "whole_file_iife": False,
        "top_level_functions": top_funcs,
        "top_level_variables": top_vars,
        "padding_aliases": padding,
        "destructured": destructured,
        "duplicate_functions": dup,
        "counts": {
            # 列表里已经做过白名单甄别（真正的垫片进 padding），
            # 这里直接用列表长度，不要再减一次 ALLOWED_TOP_LEVEL ——
            # 否则「白名单里但仍是原始定义」的符号会被扣掉两次。
            "top_level_functions": len(top_funcs),
            "top_level_variables": len(top_vars) + len(destructured),
            "padding_aliases": len(padding),
            "duplicate_functions": len(dup),
        },
    }


def _domain_progress() -> tuple[list[tuple[str, int]], int]:
    """统计 SMS 各域的函数数与仍平铺的函数数。

    只用于报告进度，不参与预算判定 —— 域切分是代码组织质量指标，
    与「全局污染」这个缺陷指标是两回事，不该混在一个门禁里。
    """
    src = DASHBOARD.read_text(encoding="utf-8")
    body = _script_body(src)
    all_fns = re.findall(r'^(?:async )?function ([A-Za-z_$][\w$]*)\(', body, re.M)

    doms: list[tuple[str, int]] = []
    covered: set[str] = set()
    for m in re.finditer(r'^  const ([A-Za-z_$][\w$]*) = \(\(\) => \{', body, re.M):
        name = m.group(1)
        start = m.start()
        depth, i = 0, start
        while i < len(body):
            if body[i] == '{':
                depth += 1
            elif body[i] == '}':
                depth -= 1
                if depth == 0:
                    i += 1
                    break
            i += 1
        fns = re.findall(r'function ([A-Za-z_$][\w$]*)\(', body[start:i])
        if fns:
            doms.append((name, len(fns)))
            covered |= set(fns)

    flat = len([f for f in all_fns if f not in covered])
    return doms, flat


def _find_duplicate_functions(lines: list[str]) -> dict:
    """同名函数覆盖检测（独立出来，供整包与非整包两条路径共用）。"""
    by_name: dict[str, list[int]] = defaultdict(list)
    for line in lines:
        m = re.search(r"\bfunction\s+([A-Za-z_$][\w$]*)\s*\(", line)
        if not m:
            continue
        indent = len(line) - len(line.lstrip())
        by_name[m.group(1)].append(indent)
    out = {}
    for name, indents in by_name.items():
        if any(v > 1 for v in Counter(indents).values()):
            out[name] = len(indents)
    return out

    return {
        "whole_file_iife": wrapped,
        "top_level_functions": [f for f in top_funcs if f not in ALLOWED_TOP_LEVEL],
        "top_level_variables": top_vars,
        "padding_aliases": padding,
        "destructured": destructured,
        "duplicate_functions": dict(dup),
        "counts": {
            "top_level_functions": len([f for f in top_funcs if f not in ALLOWED_TOP_LEVEL]),
            "top_level_variables": len(top_vars) + len(destructured),
            "padding_aliases": len(padding),
            "duplicate_functions": len(dup),
        },
    }


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--json", action="store_true", help="输出 JSON")
    ap.add_argument("--budget", action="store_true", help="与 G1 预算比对，超标非零退出")
    ap.add_argument("--verbose", "-v", action="store_true", help="列出具体符号名")
    args = ap.parse_args(argv)

    if not DASHBOARD.exists():
        print(f"✗ 找不到 {DASHBOARD}", file=sys.stderr)
        return 2

    data = collect(DASHBOARD.read_text(encoding="utf-8"))
    c = data["counts"]

    if args.json:
        print(json.dumps(data, ensure_ascii=False, indent=2))
    else:
        print(f"顶层函数        {c['top_level_functions']:3d}"
              f"   （预算 {BUDGET['top_level_functions']}）")
        print(f"顶层变量        {c['top_level_variables']:3d}"
              f"   （预算 {BUDGET['top_level_variables']}，含显式解构 {len(data['destructured'])}）")
        print(f"同名覆盖        {c['duplicate_functions']:3d}"
              f"   （预算 {BUDGET['duplicate_functions']}）")
        print(f"迁移垫片        {c['padding_aliases']:3d}"
              f"   （已登记例外，批次 8 收敛）")
        if data.get("whole_file_iife"):
            print("整包包裹        YES  （整个 script 在一个 IIFE 内 ⟹ 全局零污染）")
            # 域切分进度：整包只解决「零污染」，域切分是另一维度的工作量指标。
            # 报告它能让「还剩多少」可机器追踪，而不是每次靠人搜。
            doms, flat = _domain_progress()
            if doms:
                print()
                print("域切分进度（G1 的第二个维度，非缺陷项）：")
                for name, cnt in doms:
                    print(f"  SMS.{name:<12} {cnt:3d} 个函数")
                print(f"  平铺未划分      {flat:3d} 个函数")
        if data["duplicate_functions"]:
            print("\n  ⚠ 同名覆盖（后定义会静默覆盖前定义）：")
            for name, n in data["duplicate_functions"].items():
                print(f"    {name}  ×{n}")
        if args.verbose:
            if data["top_level_functions"]:
                print("\n  顶层函数:")
                for f in data["top_level_functions"]:
                    print(f"    {f}")
            if data["top_level_variables"]:
                print("\n  顶层变量:")
                for v in data["top_level_variables"]:
                    print(f"    {v}")

    if args.budget:
        over = []
        for key, limit in BUDGET.items():
            if c[key] > limit:
                over.append(f"{key}: {c[key]} > {limit}")
        if over:
            print("\n✗ 超出 G1 预算：" + "；".join(over), file=sys.stderr)
            return 1
        print("\n✓ 符合 G1 预算")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
