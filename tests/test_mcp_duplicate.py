"""MCP 重复端点检测（2026-12-04）。

## 用户反馈

> 明明前面已经挂载了，为什么后面同样的东西每次都会出现？
> 而且我已经删除过几次了，好像每次打开仍然会出现

## 根因

同一个 MCP 服务被以**两个键名**写进同一份配置：

```toml
[mcp_servers.hermes]
url = "https://hermes-mcp.example.com/mcp"

[mcp_servers.hermes-unified]
url = "https://hermes-mcp.example.com/mcp"   # 同一个 URL
```

界面有两个维度各显示一次：

| 列 | 依据 |
|---|---|
| 「已挂载」列头 | **端点库的 endpoint_key** |
| 「MCP 条目（分类）」 | **配置文件里的所有 key** |

于是同一个服务出现两次，用户以为「删了又出现」——实际是删了一个键名，
另一个还在。

## 判据

只比 **URL 完全相同**（去尾部斜杠）。不比 `command`：
同一个可执行文件带不同参数是合法的多实例用法。

## 输出

命中的条目带 `duplicate_of`（同组其它 key）与 `duplicate_url`，
前端据此显示「可能有重复」与「与 X 同 URL」。
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from management_snapshot import _mcp_inventory_payload  # noqa: E402

HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")


def _entry(key, url="", command="", cls="unmanaged", endpoint_key=None):
    return SimpleNamespace(key=key, url=url, command=command, args=[],
                           classification=cls, endpoint_key=endpoint_key)


class DuplicateDetectionTest(unittest.TestCase):
    def test_same_url_two_keys_are_flagged(self):
        out = _mcp_inventory_payload([
            _entry("hermes", "https://x.invalid/mcp", cls="attached"),
            _entry("hermes-unified", "https://x.invalid/mcp", cls="legacy"),
        ], {})
        self.assertEqual(out[0]["duplicate_of"], ["hermes-unified"])
        self.assertEqual(out[1]["duplicate_of"], ["hermes"])
        self.assertEqual(out[0]["duplicate_url"], "https://x.invalid/mcp")

    def test_trailing_slash_normalized(self):
        """`https://x/mcp` 与 `https://x/mcp/` 是同一个地址。"""
        out = _mcp_inventory_payload([
            _entry("a", "https://x.invalid/mcp"),
            _entry("b", "https://x.invalid/mcp/"),
        ], {})
        self.assertEqual(out[0]["duplicate_of"], ["b"])

    def test_distinct_urls_not_flagged(self):
        out = _mcp_inventory_payload([
            _entry("a", "https://x.invalid/mcp"),
            _entry("b", "https://y.invalid/mcp"),
        ], {})
        self.assertNotIn("duplicate_of", out[0])
        self.assertNotIn("duplicate_of", out[1])

    def test_same_command_is_not_duplicate(self):
        """同一个可执行文件带不同参数是合法的多实例用法，不算重复。"""
        out = _mcp_inventory_payload([
            _entry("a", command="/usr/bin/node"),
            _entry("b", command="/usr/bin/node"),
        ], {})
        self.assertNotIn("duplicate_of", out[0])

    def test_three_way_duplicate(self):
        out = _mcp_inventory_payload([
            _entry("a", "https://x.invalid/mcp"),
            _entry("b", "https://x.invalid/mcp"),
            _entry("c", "https://x.invalid/mcp"),
        ], {})
        self.assertEqual(out[0]["duplicate_of"], ["b", "c"])
        self.assertEqual(out[1]["duplicate_of"], ["a", "c"])

    def test_no_url_entries_untouched(self):
        """没有 URL 的条目（stdio 类型）不参与比较。"""
        out = _mcp_inventory_payload([
            _entry("a", command="/usr/bin/x"),
            _entry("b", command="/usr/bin/y"),
        ], {})
        for row in out:
            self.assertNotIn("duplicate_of", row)


class FrontendTest(unittest.TestCase):
    def test_table_shows_duplicate_tag(self):
        self.assertIn("mcp.dupTag", HTML)
        start = HTML.index("mcp.dupTag")
        body = HTML[max(0, start - 700):start + 400]
        self.assertIn("duplicate_of", body)

    def test_detail_lists_other_keys(self):
        self.assertIn("mcp.dupWith", HTML)
        self.assertIn("duplicate_url", HTML)

    def test_tip_explains_it_is_not_two_mounts(self):
        """提示必须说清「不是两条独立挂载」，否则用户仍然误解。"""
        import json as _json
        zh = _json.loads((ROOT / "locale" / "zh.json").read_text(encoding="utf-8"))
        tip = zh.get("mcp.dupTip", "")
        self.assertIn("不是两条独立挂载", tip)


if __name__ == "__main__":
    unittest.main()
