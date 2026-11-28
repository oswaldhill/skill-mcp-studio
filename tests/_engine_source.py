"""引擎源码的统一读取入口（A1 拆分后的兼容层）。

## 为什么需要它

A1 重构（v0.51.0 之后）把 ``scan.py`` 的两个巨型部分抽出：

| 原位置 | 现位置 | 原因 |
|---|---|---|
| ``build_parser``（803 行） | ``core/cli_parser.py`` | 单个函数过长，新增 flag 难以定位 |
| Skill/市场域 20 个 ``_run_*`` 处理器 | ``core/cli_handlers_market.py`` | 与其余处理器混在 4744 行的入口里 |

许多测试原本写 ``(ROOT / "scan.py").read_text()`` 再做正则/AST 断言。拆分后这些
断言会因「代码不在那个文件里」而假红——**测试关心的是引擎表面（有哪些 flag、
某个处理器是否只读），不是代码落在哪个文件**。

## 用法

    from _engine_source import engine_src, engine_tree

    src = engine_src()                 # 三段拼接后的源码文本
    tree = engine_tree()               # 对应的 AST

新增引擎模块时，把它加进 ``_PARTS`` 即可，无需改动各测试。
"""

from __future__ import annotations

import ast
from pathlib import Path
from typing import List

ROOT = Path(__file__).resolve().parents[1]

# 构成「引擎表面」的全部模块，顺序即拼接顺序。
_PARTS: List[Path] = [
    ROOT / "scan.py",
    ROOT / "core" / "cli_parser.py",
    ROOT / "core" / "cli_handlers_market.py",
]


def engine_parts() -> List[Path]:
    """返回实际存在的引擎源文件列表。"""
    return [p for p in _PARTS if p.exists()]


def engine_src() -> str:
    """三段引擎源码拼接后的文本（用于正则断言）。"""
    return "\n".join(p.read_text(encoding="utf-8") for p in engine_parts())


def engine_tree() -> ast.Module:
    """拼接后源码的 AST（用于结构断言）。"""
    return ast.parse(engine_src())
