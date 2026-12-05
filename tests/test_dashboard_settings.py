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

class AutoDiscoverBelongsToAgentsTabTest(unittest.TestCase):
    """「自动发现新工具」归属 IDE / Agent 标签（2026-12-05 定案）。

    ## 这张卡放错过两次

    1. **MCP tab** —— 原 `docs/DESIGN.md` §2.10 就这么写
    2. **Skill tab** —— 我按「它扫描的是技能目录」推断
    3. **IDE / Agent tab** —— 现在的结论

    两次都错的共同原因：**判据找错了**。
    目录长相、规范写法都不是判据，**产物最终被哪个界面消费**才是。

    ## 证据链

    | 环节 | 事实 |
    |---|---|
    | 发现依据 | `~/.config/*/skills` 等技能目录 |
    | 发现产物 | `{name, type, skills_paths}`，`auto_discovered: True` |
    | 数据流向 | `scan_for_new_tools` → `new_tools` → `discovered_candidates` |
    | **界面消费** | **`renderAgents()`** |
    | 与 MCP 的关系 | 零 |

    `renderAgents()` 里那段：

    > 自动发现 N 个新客户端（尚未纳入注册表），点右上角「添加 IDE / API」纳入

    ## 规范自身的一致性

    `docs/DESIGN.md:1119` 早就写着「唯一保留的页面内常驻提示块是
    `.agent-notice`（如「自动发现 N 个新客户端」）」—— 规范正文把它归在
    agents 相关处，是 §2.10 那张表写错了。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_auto_discover_in_agents_panel(self):
        start = self.HTML.index('data-panel="agents">')
        body = self.HTML[start:start + 300]
        self.assertIn("_autoDiscoverCard", body,
                      "自动发现应装配进 IDE / Agent 面板")

    def test_auto_discover_not_in_mcp_card(self):
        start = self.HTML.index("const mcpCard =")
        body = self.HTML[start:start + 200]
        self.assertNotIn("_autoDiscoverCard", body,
                         "自动发现不应出现在 MCP 卡片")

    def test_auto_discover_not_in_skill_tab(self):
        start = self.HTML.index('data-panel="skill">')
        # 只取到该行结束，否则会读到下一个 panel 行
        line_end = self.HTML.index("\n", start)
        body = self.HTML[start:line_end]
        self.assertNotIn("_autoDiscoverCard", body,
                         "自动发现不应出现在 Skill 标签")

    def test_design_doc_lists_it_under_agents(self):
        """规范文档必须与代码一致，且归在 IDE / Agent 行。"""
        doc = (ROOT / "docs" / "DESIGN.md").read_text(encoding="utf-8")
        start = doc.index("### 2.10 设置页")
        seg = doc[start:start + 2200]
        for line in seg.splitlines():
            if "自动发现" in line and line.startswith("|") and "`" in line:
                self.assertIn("agents", line, "自动发现应在 IDE / Agent 行")
                break
        else:
            self.fail("规范表格里找不到自动发现那一行")

    def test_wording_explains_what_it_discovers(self):
        import json as _json
        zh = _json.loads((ROOT / "locale" / "zh.json").read_text(encoding="utf-8"))
        self.assertIn("工具", zh.get("set.autoDiscover", ""))
        note = zh.get("set.autoDiscoverNote", "")
        self.assertIn("IDE / Agent", note)
        self.assertIn("不是 MCP 配置", note)
