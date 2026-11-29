"""G1 护栏：GUI 顶层 JS 符号的预算与同名覆盖。

## 为什么需要它

`gui/dashboard.html` 的 204 个顶层函数与 78 个顶层变量平铺在同一作用域。
本测试把「这个数字只能降不能升」变成 CI 可拦的规则，并为同名覆盖建基线。

## 为什么这不是「过度门禁」

项目已经吃过一次同名覆盖的事故（commit `c7b4309`）：
`test_design_spec_contract.py` 里出现两个同名 `ModalFamilyConsistencyTest`，
v0.42.0 的三个用例被后定义覆盖、**从未执行，而本地与 CI 一直显示全绿**。

JS 侧现在就有两处同类问题（`loadMarketSources` / `renderMarketSources` 各两份），
它们在同一作用域、后者静默覆盖前者。本文件把这两处**登记为已知缺陷**，
并要求：修掉一处就下调一次基线 —— 防止「修了没记住」或「又新增一处没人发现」。

## 基线维护方式

`BASELINE` 里的数字是 2026-11-29 的实测值。G1 每完成一个批次，
应同步下调对应数字（只许降）。新增顶层符号 → 本测试失败。
"""

import json
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "check_top_level_symbols.py"

# 2026-11-29 实测基线（只许下调，不许上调）。
BASELINE = {
    "top_level_functions": 204,
    "top_level_variables": 78,
    "duplicate_functions": 2,
}


def _stats() -> dict:
    out = subprocess.run(
        [sys.executable, str(TOOL), "--json"],
        capture_output=True, text=True, cwd=ROOT, timeout=60,
    )
    if out.returncode != 0:
        raise RuntimeError(f"统计工具执行失败: {out.stderr[:300]}")
    return json.loads(out.stdout)["counts"]


class TopLevelBudgetTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.counts = _stats()

    def test_top_level_functions_do_not_grow(self):
        """顶层函数数不得增长 —— G1 的目标是把它降到 0。"""
        self.assertLessEqual(
            self.counts["top_level_functions"], BASELINE["top_level_functions"],
            "新增了顶层函数。G1 要求新代码放进 SMS.<域> 命名空间；"
            "若确属必要，请说明理由并同步下调 BASELINE",
        )

    def test_top_level_variables_do_not_grow(self):
        """顶层变量数不得增长 —— 状态应收进对应域的闭包。"""
        self.assertLessEqual(
            self.counts["top_level_variables"], BASELINE["top_level_variables"],
            "新增了顶层变量。私有状态应放在 SMS.<域> 的 IIFE 闭包内，"
            "不要挂在全局",
        )

    def test_duplicate_functions_do_not_grow(self):
        """同名覆盖不得增加 —— 这是会导致「静默失效 + 全绿」的缺陷类型。"""
        self.assertLessEqual(
            self.counts["duplicate_functions"], BASELINE["duplicate_functions"],
            "新增了同名函数覆盖。后定义会静默覆盖前定义，"
            "功能不生效但测试可能全绿（参见 commit c7b4309 的事故）",
        )


class KnownDuplicatesTest(unittest.TestCase):
    """把已知的两处同名覆盖显式登记。

    它们修掉后，本用例会因为「找不到了」而失败 —— 那时应删除对应用例，
    并把 `BASELINE['duplicate_functions']` 一起下调。
    """

    KNOWN = {
        # 函数名: 期望的出现次数（≥2 表示确有覆盖）
        "loadMarketSources": 2,
        "renderMarketSources": 2,
    }

    def test_known_duplicates_are_still_tracked(self):
        data = json.loads(subprocess.run(
            [sys.executable, str(TOOL), "--json"],
            capture_output=True, text=True, cwd=ROOT, timeout=60,
        ).stdout)["duplicate_functions"]

        for name, expected in self.KNOWN.items():
            with self.subTest(name=name):
                actual = data.get(name, 0)
                self.assertEqual(
                    actual, expected,
                    f"{name} 的出现次数变了（期望 {expected}，实际 {actual}）。"
                    "若已修复：请从本测试的 KNOWN 中删除该项，并把 "
                    "BASELINE['duplicate_functions'] 下调 1",
                )


if __name__ == "__main__":
    unittest.main()
