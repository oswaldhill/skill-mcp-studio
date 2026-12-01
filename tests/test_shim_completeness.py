"""域内导出的函数，若在域外被**裸调用**，必须有顶层垫片。

## 为什么需要（2026-12-01 用户实测崩溃）

用户点写操作时弹框：

    操作失败：后台操作失败：Can't find variable: refreshBlocks

根因：`refreshBlocks` 在 G1 解环时迁进了 `SMS.cli` 域，域内 return 也导出了它，
但**漏了顶层垫片**。而域外有 36 处裸调用 `refreshBlocks([...])` ——
没有垫片，每一处都是 `ReferenceError`。

## 为什么六层验证没抓到

因为它只在**触发写操作时**才执行。页面静态加载、切换页面、读 KPI 都不碰它：

| 验证层 | 为什么没抓到 |
|---|---|
| L1 结构 | 只看顶层函数/变量计数，域内 export 不参与 |
| L2 JavaScriptCore | 只验证「加载无异常」，不点按钮 |
| L3 Chrome 渲染 | 只查 DOM 锚点 |
| L4 真机六页 | 只切页读文本，不点写操作 |

**这类缺陷只能靠静态一致性检查或真实点击覆盖。** 本文件做前者 ——
它便宜、可靠、不需要 Chrome，且在 CI 里必然运行。

## 判据

对每个「域内定义 + 域内导出」的名字：
- 若它在**域外**有裸调用（前面不是 `.`、不是 `SMS.<域>.` 前缀），必须有垫片
- 若它只以 `SMS.<域>.name(...)` 形式出现，可不设垫片

这样既抓住遗漏，又不强迫给纯内部函数加垫片。
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HTML = ROOT / "gui" / "dashboard.html"


def _load():
    src = HTML.read_text(encoding="utf-8")
    body = src[src.index("<script>") + 8: src.index("</script>")]
    return src, body


def _exported_names(block: str) -> set:
    """取一段域代码里**域级 return 对象**导出/定义的所有名字。

    必须按括号配对解析 —— 域级 return 是多行对象，且含 `get x()`/`set x()`
    这类访问器。用 `\{([^}]*)\}` 之类的正则会漏掉（accessor 体内有 `}`）。
    """
    names: set = set()
    for rm in re.finditer(r"^    return \{", block, re.M):
        start = rm.end() - 1
        depth = 0
        i = start
        while i < len(block):
            c = block[i]
            if c == "{":
                depth += 1
            elif c == "}":
                depth -= 1
                if depth == 0:
                    i += 1
                    break
            i += 1
        body = block[start + 1:i - 1]
        # 去掉访问器与外层括号，取裸标识符
        body = re.sub(r"\b(get|set)\s+(\w+)\(\)\s*\{[^{}]*\}", r"\2", body)
        names |= set(re.findall(r"(?<![.\w$])([A-Za-z_$][\w$]*)\s*(?:,|$)", body, re.M))
        # 属性简写、key: value、函数参数等都要能命中；再补一遍裸标识符
        names |= set(re.findall(r"^\s*([A-Za-z_$][\w$]*)\s*,?\s*$", body, re.M))
    return names


class ShimCompletenessTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.src, cls.body = _load()

        # 域内定义
        cls.in_domain = set(re.findall(
            r"^    (?:async )?function ([A-Za-z_$][\w$]*)\(", cls.body, re.M))
        cls.domain_exports = cls.in_domain & _exported_names(cls.body)
        # 顶层垫片
        cls.shims = set(re.findall(
            r"^const ([A-Za-z_$][\w$]*) = SMS\.[\w$]+\.[A-Za-z_$][\w$]*;",
            cls.src, re.M))

    def test_no_missing_shim_for_bare_calls(self):
        """**域外**裸调用必须有垫片 —— 这是本次崩溃的直接判据。

        关键限定：只统计**域名之外**的裸调用。域内互相调用（如 `SMS.ui` 里的
        `openPalette()`）不需要垫片 —— 它们在同一个闭包里，天然可见。
        """
        # 域外区：整个 <script> 去掉所有域 IIFE 的内容
        domain_blocks = []
        for m in re.finditer(r"^  const \w+ = \(\(\) => \{", self.body, re.M):
            i = m.start()
            depth = 0
            while i < len(self.body):
                if self.body[i] == "{":
                    depth += 1
                elif self.body[i] == "}":
                    depth -= 1
                    if depth == 0:
                        i += 1
                        break
                i += 1
            domain_blocks.append((m.start(), i))
        outside = []
        prev = 0
        for s, e in domain_blocks:
            outside.append(self.body[prev:s])
            prev = e
        outside.append(self.body[prev:])
        tail = self.src[self.src.index("</script>"):]
        outside_src = "\n".join(outside) + "\n" + tail

        offenders = []
        for name in sorted(self.domain_exports - self.shims):
            pattern = re.compile(rf"(?<![.\w$]){re.escape(name)}\s*\(")
            if pattern.search(outside_src):
                offenders.append(name)
        self.assertEqual(
            offenders, [],
            "这些函数在域外被裸调用但缺顶层垫片，运行时会 "
            f"ReferenceError: {offenders}",
        )

    def test_refresh_blocks_has_shim(self):
        """专项回归：refreshBlocks 漏垫片导致用户点写操作即崩。"""
        self.assertIn(
            "const refreshBlocks = SMS.cli.refreshBlocks;", self.src,
            "refreshBlocks 缺顶层垫片 —— 域外 36 处裸调用会全部 ReferenceError",
        )

    def test_shims_point_to_real_exports(self):
        """垫片指向的名字必须真的在对应域里导出，防止写错域名。"""
        exports_by_domain = {}
        for m in re.finditer(r"^  const (\w+) = \(\(\) => \{", self.body, re.M):
            name = m.group(1)
            i = m.start()
            depth = 0
            while i < len(self.body):
                if self.body[i] == "{":
                    depth += 1
                elif self.body[i] == "}":
                    depth -= 1
                    if depth == 0:
                        i += 1
                        break
                i += 1
            block = self.body[m.start():i]
            exports_by_domain[name] = _exported_names(block)

        bad = []
        for shim, domain, target in re.findall(
                r"(?:^|;|\n)\s*const ([A-Za-z_$][\w$]*) = SMS\.([\w$]+)\.([A-Za-z_$][\w$]*);",
                self.src, re.M):
            if domain not in exports_by_domain:
                bad.append(f"{shim}: 域 {domain} 不存在")
            elif target not in exports_by_domain[domain]:
                bad.append(f"{shim}: 域 {domain} 未导出 {target}")
        self.assertEqual(bad, [], f"垫片指向错误：{bad[:5]}")


if __name__ == "__main__":
    unittest.main()
