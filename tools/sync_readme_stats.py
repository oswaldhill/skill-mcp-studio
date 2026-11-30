"""统计 README 里会过期的规模数字，并校验它们与代码一致。

## 为什么需要它（2026-11-30 评审）

`README.md` 里有四处写死的规模数字，全部已经过期：

| 位置 | 声称 | 实际 |
|---|---|---|
| L167 | 完整参数 138 个 | 195 |
| L13 | 75 个领域模块 | 77 |
| L102 | tests 共 136 个文件 | 145 |
| L13/L79/L99/L488 | 「七页」管理台 | 侧栏 6 页（容器 7 个） |

没有测试守住它们 —— 文档里手写的数字必然过期，这是可预期的结果。

## 做法

README 里改为**标记占位**，由本脚本填数：

    <!--stats:cli-options-->195<!--/stats-->

`--check` 校验标记内的值与实际一致；`--fix` 就地更新。

这样数字不再需要人记，也不会漏改。测试 `test_readme_stats.py` 调
`--check`，任何一处漂移都会红。
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
README = ROOT / "README.md"

# 标记名 → 取值函数


def _cli_options() -> int:
    """`scan.py --help` 的选项数（形如 `  --flag` 的行）。"""
    proc = subprocess.run(
        [sys.executable, str(ROOT / "scan.py"), "--help"],
        capture_output=True,
        text=True,
        timeout=180,
    )
    return len(re.findall(r"^  --", proc.stdout, re.M))


def _core_modules() -> int:
    return len(list((ROOT / "core").glob("*.py")))


def _test_files() -> int:
    return len(list((ROOT / "tests").glob("test_*.py")))


def _gui_pages_sidebar() -> int:
    """侧栏可点击的页面数（`data-page` 去重）。"""
    src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
    return len(set(re.findall(r'data-page="([a-z]+)"', src)))


def _gui_pages_total() -> int:
    """页面容器总数（含从概览跳转进入、不在侧栏的「变更详情」）。"""
    src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
    return len(set(re.findall(r'id="page-([a-z]+)"', src)))


METRICS = {
    "cli-options": ("完整 CLI 参数个数", _cli_options),
    "core-modules": ("core/ 下的领域模块数", _core_modules),
    "test-files": ("tests/ 下的测试文件数", _test_files),
    "gui-pages-sidebar": ("侧栏页面数", _gui_pages_sidebar),
    "gui-pages-total": ("页面容器总数（含跳转页）", _gui_pages_total),
}

PATTERN = re.compile(r"<!--stats:([a-z-]+)-->(.*?)<!--/stats-->", re.S)


def _actual() -> dict[str, str]:
    return {key: str(fn()) for key, (_desc, fn) in METRICS.items()}


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    g = ap.add_mutually_exclusive_group(required=True)
    g.add_argument("--check", action="store_true", help="校验标记内的值是否与代码一致")
    g.add_argument("--fix", action="store_true", help="就地写回最新值")
    g.add_argument("--print", action="store_true", help="只打印当前统计")
    args = ap.parse_args(argv)

    actual = _actual()

    if args.print:
        for key, (_desc, _fn) in METRICS.items():
            print(f"  {key:<20} {actual[key]:>5}   {_desc}")
        return 0

    text = README.read_text(encoding="utf-8")
    found = dict(PATTERN.findall(text))
    missing = sorted(set(METRICS) - set(found))
    unknown = sorted(set(found) - set(METRICS))

    if missing:
        print(f"✗ README 缺少统计标记: {missing}", file=sys.stderr)
        print("  应为每个指标写 <!--stats:<name>-->N<!--/stats-->", file=sys.stderr)
        return 1
    if unknown:
        print(f"✗ README 有未知的统计标记: {unknown}", file=sys.stderr)
        return 1

    stale = [
        (key, found[key].strip(), actual[key])
        for key in METRICS
        if found[key].strip() != actual[key]
    ]

    if stale:
        icon = "✗" if args.check else "✎"
        for key, got, want in stale:
            print(f"  {icon} {key}: README 写 {got}，实际 {want}")
        if not args.fix:
            print(
                "\n✗ README 规模数字过期。运行 `python3 tools/sync_readme_stats.py --fix` 更新。",
                file=sys.stderr,
            )
            return 1
        for key, _got, want in stale:
            text = re.sub(
                rf"(<!--stats:{re.escape(key)}-->).*?(<!--/stats-->)",
                rf"\g<1>{want}\g<2>",
                text,
                flags=re.S,
            )
        README.write_text(text, encoding="utf-8")
        print(f"\n✓ 已更新 {len(stale)} 处")
        return 0

    print(f"✓ README 规模数字全部与代码一致（{len(METRICS)} 项）")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
