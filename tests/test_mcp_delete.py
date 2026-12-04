"""MCP 条目删除：高风险可见性（2026-12-04）。

## 用户反馈

> 明明前面已经挂载了，为什么后面同样的东西每次都会出现？
> 而且我已经删除过几次了，好像每次打开仍然会出现

## 查证结论

**两件不同的事被看成一件事了**：

1. 「已挂载」列的头是**端点名**（`hermes-home` / `K8s`）
2. 「MCP 条目（分类）」列列出**配置文件里的所有条目**

`hermes-unified` 与端点库里的 `hermes-home` URL 相同但键名不同，
所以两边都出现 —— 不是重复，是两个不同维度。

## 但「删了几次还在」是真问题，两个原因

a) 「清理旧 MCP」按钮只删 `legacy` 分类，**不碰 unmanaged**
b) `node_repl` 的命令在 `ChatGPT.app` 包内 → 判为高风险 →
   `--remove-mcp-entry` **默认拒绝**，必须 `--force-high-risk`

用户点「清理」看不到效果，以为删不掉。

## 修法

未纳管标签上直接标出「含 N 条需强确认」，不必先盲点一次再猜。
"""

from __future__ import annotations

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")


class HighRiskVisibilityTest(unittest.TestCase):
    """高风险条目必须在表格上标明「需强确认」（2026-12-04 用户反馈）。

    ## 用户反馈

    > 明明前面已经挂载了，为什么后面同样的东西每次都会出现？
    > 而且我已经删除过几次了，好像每次打开仍然会出现

    ## 查证结论

    **两件不同的事被看成一件事了**：

    1. 「已挂载」列的头是**端点名**（`hermes-home` / `K8s`）
    2. 「MCP 条目（分类）」列列出**配置文件里的所有条目**

    `hermes-unified` 与端点库里的 `hermes-home` URL 相同但键名不同，
    所以两边都出现 —— 不是重复，是两个不同维度。

    ## 但「删了几次还在」是真问题，两个原因

    a) 「清理旧 MCP」按钮只删 `legacy` 分类，**不碰 unmanaged**
    b) `node_repl` 的命令在 `ChatGPT.app` 包内 → 判为高风险 →
       `--remove-mcp-entry` **默认拒绝**，必须 `--force-high-risk`

    用户点「清理」看不到效果，以为删不掉。

    ## 修法

    未纳管标签上直接标出「含 N 条需强确认」，不必先盲点一次再猜。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_high_risk_count_shown_in_tag(self):
        self.assertIn("mcp.needForce", self.HTML)
        start = self.HTML.index("mcp.nUnmanaged")
        body = self.HTML[max(0, start - 800):start + 800]
        self.assertIn("highUnm", body, "标签应统计高风险条数")

    def test_single_delete_passes_force_flag(self):
        """单条删除在高风险时必须带 --force-high-risk。"""
        start = self.HTML.index("async function removeMcpEntry(")
        body = self.HTML[start:start + 1200]
        self.assertIn("--force-high-risk", body)
        self.assertIn("confirmTypedKeyModal", body,
                      "高风险删除应要求输入键名确认")

    def test_bulk_delete_has_include_high_option(self):
        """批量清理必须提供「包含高风险」选项。"""
        self.assertIn("--include-high-risk", self.HTML)
        self.assertIn("mcpcls-include-high", self.HTML)


if __name__ == "__main__":
    unittest.main()
