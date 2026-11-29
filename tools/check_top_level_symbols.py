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


def collect(src: str) -> dict:
    body = _script_body(src)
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
        m = re.match(r"(?:let|const|var)\s+([A-Za-z_$][\w$]*)\s*=", line)
        if m:
            name = m.group(1)
            if name in ALLOWED_TOP_LEVEL and name != SMS_ROOT:
                padding.append(name)
            elif name == SMS_ROOT:
                pass                       # 本体单独计数，不算垫片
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

    # 同名覆盖：所有 function 声明（含嵌套），按「缩进 + 名字」判同层重复
    dup = Counter()
    by_name: dict[str, list[int]] = defaultdict(list)
    for idx, line in enumerate(lines):
        m = re.search(r"\bfunction\s+([A-Za-z_$][\w$]*)\s*\(", line)
        if not m:
            continue
        indent = len(line) - len(line.lstrip())
        by_name[m.group(1)].append(indent)

    for name, indents in by_name.items():
        # 同缩进出现 >1 次 = 同层覆盖（真问题）
        if any(v > 1 for v in Counter(indents).values()):
            dup[name] = len(indents)

    return {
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
