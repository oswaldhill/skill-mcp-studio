"""`_js_source.function_body` 自身的护栏。

## 为什么给辅助函数写测试

它是「按函数名从源码取函数体」的公共工具，被多个测试依赖。
若它自己出错（截断、多取、少取），依赖它的测试会**集体给出错误结论** ——
要么假失败（以为代码坏了），要么假通过（没检查到该检查的部分）。

这类「工具本身错了」比「被测代码错了」更难发现，所以单独钉住。

## 覆盖的易错点（都是 G1 期间真实踩过的）

1. 函数缩进 4 格（在 SMS.<域> 内）—— 按顶格找会失灵
2. 参数默认值是对象字面量 `opts = {}` —— 朴素括号计数会提前闭合
3. 函数体内含大量嵌套函数 —— 按「下一个 function」找会截断
4. 函数体内含带花括号的字符串/模板串 —— 不跳字符串会算错括号
5. `async function` —— 前缀处理不能吃字符
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from _js_source import function_body, has_function, load_source  # noqa: E402


class FunctionBodyTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.src = load_source()

    def test_returns_complete_braced_body(self):
        for name in ("renderEndpointStatus", "runTaskModal", "sharedRulesCard",
                     "skillCategory", "showToast", "renderHomeListView"):
            with self.subTest(name=name):
                body = function_body(self.src, name)
                self.assertTrue(body.startswith("function ") or
                                body.startswith("async function "),
                                f"{name} 应从 function 关键字开始")
                self.assertTrue(body.rstrip().endswith("}"),
                                f"{name} 应以函数收尾的 }} 结束（可能被截断）")

    def test_handles_param_default_object(self):
        """`showToast(kind, text, opts = {})` —— 参数里的 {} 不能提前闭合。"""
        body = function_body(self.src, "showToast")
        self.assertIn("opts", body)
        # 完整函数里有 body.appendChild / 定时器等；截断版只有签名
        self.assertIn("appendChild", body, "提取被截断：只拿到了签名")

    def test_handles_async_prefix(self):
        body = function_body(self.src, "runTaskModal")
        self.assertTrue(body.startswith("async function runTaskModal"),
                        "async 前缀应保留，不能被剥成 sync")

    def test_does_not_swallow_following_functions(self):
        """取小函数时不能把后面的同级函数也包进来。"""
        small = function_body(self.src, "skillCategory")
        self.assertLess(len(small), 1000, "取多了：把后续函数也包含进来")
        # 后面的函数名不应出现在它体内
        self.assertNotIn("function skillDisplayName", small)

    def test_big_function_not_truncated(self):
        body = function_body(self.src, "renderSettings")
        self.assertGreater(len(body), 15000,
                           "2 万字符的大函数被截断了 —— 括号配对可能被字符串干扰")

    def test_braces_inside_strings_ignored(self):
        """函数体里的模板串含花括号时，括号计数要跳过它。"""
        # renderHomeListView 内含大量 `<td>${...}</td>` 模板串
        body = function_body(self.src, "renderHomeListView")
        self.assertTrue(body.rstrip().endswith("}"))
        self.assertGreater(len(body), 10000)

    def test_missing_function_raises(self):
        with self.assertRaises(AssertionError):
            function_body(self.src, "___no_such_function___")

    def test_has_function_is_indent_agnostic(self):
        """`has_function` 不关心缩进层级（域内 / 顶层都算存在）。"""
        self.assertTrue(has_function(self.src, "renderEndpointStatus"))
        self.assertFalse(has_function(self.src, "___no_such_function___"))


if __name__ == "__main__":
    unittest.main()
