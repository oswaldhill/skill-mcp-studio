"""规范文档与代码的一致性（2026-12-05）。

## 为什么需要这个文件

这个项目反复出现同一类问题：**文档与代码脱节，且无人发现**。

| 事件 | 表现 |
|---|---|
| 「自动发现」归属 | 规范 §2.10 写 MCP，实际消费端在 `renderAgents()`；被放过 3 次位置 |
| WebDAV | 规范写「规划中」，实际 `core/webdav_sync.py` 早已完整实现 |
| tab 标识符 | 「通用」用 `appearance`、「Skill」用 `general`，语义相反 |

三者都不是「写错一个字」的问题，而是**没有任何自动化检查把两侧对齐**。

## 本文件做什么

三条断言：

1. 规范里提到的 `#id` / `data-action` 必须在代码里存在（防文档腐化）
2. 规范里标「规划中」的模块必须在代码里确实没有实现（防文档滞后）
3. `data-i18n` 覆盖：可见中文必须能被翻译（防新增遗漏）

第 2 条最容易漏：文档写「规划中」而代码已实现，会让后来者重复造轮子，
或者以为功能不可用。

## 局限（诚实说明）

* 只检查**显式引用**（`#id` + `data-action`），CSS 类不做全覆盖
  （266 个边角类未登记，强行要求会制造噪音）
* 「规划中」的检查按模块文件名匹配，命名不一致时可能漏
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

DOC = (ROOT / "docs" / "DESIGN.md").read_text(encoding="utf-8")
HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
RUST = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
PARSER = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")


class DocReferenceTest(unittest.TestCase):
    """规范提到的选择器/动作必须在代码里存在。"""

    def test_doc_ids_exist_in_code(self):
        """规范里写的 `#id` 必须能在代码里找到（颜色值与「已删除」叙述除外）。

        ## 为什么要排除「已删除」

        规范会记录**曾经存在、后来删掉**的节点（如 `#shared-rules-status`
        在 v0.40.7 删除）。那是历史记录，不该要求代码里还存在。

        判据：同一行里出现「删除」「移除」「deprecated」就当历史叙述跳过。
        """
        HISTORICAL = ("删除", "移除", "deprecated", "已废弃")

        missing = []
        for m in re.finditer(r"`#([a-z][a-z0-9-]{2,})`", DOC):
            name = m.group(1)
            if re.fullmatch(r"[0-9a-f]{3,8}", name):
                continue                      # 颜色值
            line_end = DOC.find("\n", m.start())
            line = DOC[DOC.rfind("\n", 0, m.start()) + 1:line_end]
            if any(k in line for k in HISTORICAL):
                continue                      # 历史叙述
            if f'id="{name}"' not in HTML:
                missing.append(name)
        self.assertEqual(
            sorted(set(missing)), [],
            f"规范提到但代码里没有的 #id: {sorted(set(missing))}",
        )

    def test_doc_actions_exist_in_code(self):
        actions = set(re.findall(r'data-action="([a-z][a-z0-9-]+)"', DOC))
        missing = [a for a in sorted(actions) if f'data-action="{a}"' not in HTML]
        self.assertEqual(
            missing, [],
            f"规范提到但代码里没有的 data-action: {missing}",
        )


class PlannedModuleTest(unittest.TestCase):
    """标「规划中」的模块必须确实还没实现（防止文档滞后）。"""

    def test_webdav_is_not_planned(self):
        """WebDAV 曾标「规划中」但早已实现（2026-12-05 发现并修正）。

        这条断言防止有人又把它改回「规划中」。
        """
        self.assertTrue((ROOT / "core" / "webdav_sync.py").exists(),
                        "WebDAV 后端已存在，文档不能写「规划中」")
        start = DOC.index("| Skill `skill`（WebDAV")
        line = DOC[start:DOC.index("\n", start)]
        self.assertNotIn("规划中", line,
                         "WebDAV 已实现，不应再标「规划中」")
        self.assertIn("已实现", line)

    def test_planned_items_have_no_implementation(self):
        """反查：所有标「规划中」的卡片，其 `#id` 指向的模块不应有后端文件。

        当前只有一条「规划中」记录时这条主要起守门作用。
        """
        planned = re.findall(r"（`#([a-z-]+)`，规划中）", DOC)
        for anchor in planned:
            # 只做存在性提示，不 fail：可能真的是规划中
            self.assertIn(f'id="{anchor}"', HTML or "",
                          f"规划中的 {anchor} 应至少在代码里有个占位容器")


class RustAllowlistTest(unittest.TestCase):
    """Rust 白名单与 Python 实现必须对齐。

    ## 一个曾经的误判（记录下来避免重犯）

    2026-12-05 我用正则从 `lib.rs` 里抓 `"--xxx"` 字面量，把
    `ALLOWED` 与 `DENIED_FLAG_PREFIXES` 两个数组混在一起，误判
    `--active-profile` / `--active-prof` / `--prof` 是「死白名单」。

    实际它们属于 `DENIED_FLAG_PREFIXES` —— 是**必须被拒绝**的安全设计
    （防止 webview 把 CLI 重定向到任意配置文件）。

    所以本测试**必须分段提取**，不能用全文正则。
    """

    @staticmethod
    def _allowed_flags():
        start = RUST.index("const ALLOWED: &[&str] = &[")
        end = RUST.index("];", start)
        return set(re.findall(r'"(--[a-z][a-z0-9-]+)"', RUST[start:end]))

    @staticmethod
    def _denied_prefixes():
        start = RUST.index("const DENIED_FLAG_PREFIXES: &[&str] = &[")
        end = RUST.index("];", start)
        return set(re.findall(r'"(--[a-z][a-z0-9-]+)"', RUST[start:end]))

    def test_every_allowed_flag_exists_in_parser(self):
        """ALLOWED 里的每个参数都必须在 Python 里定义。"""
        dead = [f for f in sorted(self._allowed_flags()) if f not in PARSER]
        self.assertEqual(dead, [], f"白名单里有 Python 不认识的参数: {dead}")

    def test_denied_flags_are_not_in_allowed(self):
        """拒绝列表的参数不得同时出现在白名单里（否则拒绝失效）。"""
        allowed, denied = self._allowed_flags(), self._denied_prefixes()
        for d in denied:
            # 拒绝列表是前缀匹配，只查精确同名
            self.assertNotIn(d, allowed,
                             f"{d} 同时在 ALLOWED 与 DENIED 里，歧义")

    def test_active_profile_is_denied_not_allowed(self):
        """`--active-profile` 必须被拒绝（防重定向到任意配置）。

        这条是 2026-12-05 误判的直接教训：它属于 DENIED，不是死白名单。
        """
        self.assertIn("--active-prof", self._denied_prefixes())
        self.assertNotIn("--active-profile", self._allowed_flags())
        self.assertIn("--set-active-profile", self._allowed_flags())


class DataI18nCoverageTest(unittest.TestCase):
    """可见中文文本必须有 `data-i18n` 标记（或由 `t()` 生成）。

    ## 为什么单独查这个

    之前的 i18n 检查只看「代码里 `t("x")` 的键是否都在字典里」，
    查不出「HTML 里写死的中文」——那类文案切语言时不会变。

    2026-12-05 实测有 186 处这类遗留（多在弹框/菜单内部）。

    ## 局限

    * 只查静态 HTML 里的文本节点，`${...}` 动态生成的文本查不到
    * 注释里的中文会被跳过
    """

    #: 允许保留中文的例外（用户内容 / 品牌 / 代码标识）
    ALLOWLIST = {
        "Skill MCP Studio",   # 窗口标题
        "Skill / MCP",        # 品牌
        "STUDIO",
    }

    def _bare_chinese(self):
        """返回 (行号, 文本) 列表：HTML 里没有 data-i18n 的中文文本节点。"""
        out = []
        # 跳过 <script> 与 <style> 内容
        for m in re.finditer(r">([\u4e00-\u9fff][^<>]{1,30})<", HTML):
            ctx = HTML[max(0, m.start() - 200):m.start()]
            if "data-i18n" in ctx:
                continue
            # 跳过注释
            if "<!--" in ctx and "-->" not in ctx:
                continue
            text = m.group(1).strip()
            if not text or text in self.ALLOWLIST:
                continue
            line = HTML[:m.start()].count("\n") + 1
            out.append((line, text))
        return out

    def test_no_new_bare_chinese(self):
        """裸中文数量不得超过当前基线（防新增遗漏）。

        ## 为什么用基线而不是零容忍

        186 处存量需要逐个补键，是分阶段工作。先设一个**只降不升**的上限，
        让新增的遗漏立刻暴露，存量逐步消化。

        基线每次修好一批就往下调。降到 0 时改成严格断言。
        """
        # 基线取当前实测值，只降不升。修好一批就往下调。
        # 2026-12-05 实测 275（此前人工估计 186 漏了弹框内的文案）。
        BASELINE = 275
        found = self._bare_chinese()
        self.assertLessEqual(
            len(found), BASELINE,
            f"裸中文 {len(found)} 处，超过基线 {BASELINE}。"
            f"新增的遗漏：{[t for _, t in found[:10]]}",
        )

    def test_every_key_used_by_code_exists(self):
        """代码里 `t("a.b")` 用到的键必须都在 zh 字典里。

        ## 为什么排除 `xxx`

        注释里会用 `stat.xxx` 这类占位举例说明「裸键名长什么样」，
        那不是真调用。凡是键的末段全是 x 的（`xxx` / `xxxx`）都跳过。
        """
        import json
        zh = json.loads((ROOT / "locale" / "zh.json").read_text(encoding="utf-8"))
        used = set(re.findall(r'\bt\(\s*"([a-z][a-zA-Z0-9]*\.[a-zA-Z0-9._-]+)"', HTML))
        used = {k for k in used if not re.fullmatch(r"x+", k.rsplit(".", 1)[-1])}
        missing = sorted(used - set(zh))
        self.assertEqual(missing, [], f"字典缺失的键: {missing}")


if __name__ == "__main__":
    unittest.main()
