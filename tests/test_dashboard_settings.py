"""设置页的标签归属（2026-12-04）。

## 「自动发现」放错位置

用户反馈：

> 这里自动发现的目录都是 skill 的目录，但是打开的却是 MCP 的设置，
> 这个是放错位置了 还是实际上就弄错了？

**纯放错位置。** 老的装配是：

```js
const mcpCard = `${_activeProfileCard}${_autoDiscoverCard}<div ...`;
```

`_autoDiscoverCard` 被拼进了 `mcpCard`，于是「MCP」标签下出现了
`~/.config/*/skills` / `~/.*/skills` 这些**技能目录**扫描路径。

## 它的真实归属

| 项 | 值 |
|---|---|
| 配置 | `config.yaml` 的 `auto_discover` 段 |
| 消费方 | `run_scan(auto_discover=...)` |
| 用途 | 自动发现未登记的**技能**目录 |

与 MCP 端点、凭据、活动 profile 完全无关，应归 Skill 标签。
"""

from __future__ import annotations

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

class AutoDiscoverBelongsToMcpTabTest(unittest.TestCase):
    """「自动发现」归属 MCP 标签（按 docs/DESIGN.md §2.10 规范）。

    ## 我犯过的错（记录在此，避免后人重犯）

    用户问：

    > 这里自动发现的目录都是 skill 的目录，但是打开的却是 MCP 的设置，
    > 这个是放错位置了 还是实际上就弄错了？

    我当时按「它扫描的是技能目录」判断归属，把它移到了 Skill 标签。
    **这是错的** —— DESIGN.md §2.10 明确列在 MCP tab：

    > | MCP `mcp` | 活动端点、**自动发现**（开关 + 扫描路径只读）、
    >   MCP 端点库、MCP 端点凭据 |

    用户随后纠正：

    > 这个你需要按照规范和实际内容检查一下，给我一个确认之后再进行修改，
    > 而不是随便修改

    ## 它实际在发现什么

    `core/scanner.py:scan_for_new_tools` 的产物是
    `discovered_tools.yaml` 里的**新工具（IDE / Agent）**，`auto_discovered: True`。
    扫描路径是「各工具存放技能的目录」= 发现的**线索**，不是 MCP 配置。

    ## 结论

    位置按规范留在 MCP；**问题出在措辞**让用户以为这是技能设置。
    所以改措辞（标题「自动发现新工具」、路径行「技能目录线索」、
    说明里点明「这些是发现的线索，不是 MCP 配置」），不改位置。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_auto_discover_in_mcp_card(self):
        start = self.HTML.index("const mcpCard =")
        body = self.HTML[start:start + 300]
        self.assertIn("_autoDiscoverCard", body,
                      "自动发现应装配进 mcpCard（DESIGN.md §2.10）")

    def test_auto_discover_not_in_skill_tab(self):
        start = self.HTML.index('data-panel="general">')
        body = self.HTML[start:start + 400]
        self.assertNotIn("_autoDiscoverCard", body,
                         "自动发现不应出现在 Skill 标签")

    def test_wording_explains_what_it_discovers(self):
        """措辞必须说清「在发现工具」而非「在管理技能」。"""
        import json as _json
        zh = _json.loads((ROOT / "locale" / "zh.json").read_text(encoding="utf-8"))
        self.assertIn("工具", zh.get("set.autoDiscover", ""))
        note = zh.get("set.autoDiscoverNote", "")
        self.assertIn("IDE / Agent", note, "说明里要点明发现的是工具")
        self.assertIn("不是 MCP 配置", note, "要主动澄清这些路径不是 MCP 配置")

    def test_design_doc_still_says_mcp(self):
        """规范文档必须与代码一致（这条防止只改代码不改规范）。"""
        doc = (ROOT / "docs" / "DESIGN.md").read_text(encoding="utf-8")
        start = doc.index("### 2.10 设置页")
        seg = doc[start:start + 1500]
        self.assertIn("自动发现", seg)
        # 该行必须在 MCP 那一行
        for line in seg.splitlines():
            if "自动发现" in line and "|" in line:
                self.assertIn("mcp", line, "自动发现应在 MCP 行")
                break
