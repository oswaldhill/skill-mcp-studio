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

class AutoDiscoverBelongsToSkillTabTest(unittest.TestCase):
    """「自动发现」必须放在 Skill 标签，不能出现在 MCP 标签（2026-12-04）。

    ## 用户反馈

    > 这里自动发现的目录都是 skill 的目录，但是打开的却是 MCP 的设置，
    > 这个是放错位置了 还是实际上就弄错了？

    ## 答案：纯放错位置

    ```js
    // 老的装配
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

    与 MCP 端点、凭据、活动 profile 完全无关。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_auto_discover_not_in_mcp_card(self):
        start = self.HTML.index("const mcpCard =")
        body = self.HTML[start:start + 200]
        self.assertNotIn("_autoDiscoverCard", body,
                         "自动发现不得出现在 MCP 卡片里")

    def test_auto_discover_in_skill_tab_panel(self):
        start = self.HTML.index('data-panel="general">')
        body = self.HTML[start:start + 400]
        self.assertIn("_autoDiscoverCard", body,
                      "自动发现应装配进 Skill 标签（data-panel=general）")

    def test_mcp_tab_keeps_endpoint_content(self):
        """MCP 标签仍要有活动端点与端点库，不能连带被搬空。"""
        start = self.HTML.index("const mcpCard =")
        body = self.HTML[start:start + 400]
        self.assertIn("_activeProfileCard", body)
