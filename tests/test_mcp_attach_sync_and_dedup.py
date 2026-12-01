"""回归：MCP 申报同步（纳管）与重复条目检测。

对应 2026-11-22 用户实测的两个缺陷：

1. **绿色 1/1 骗人**：Codex 的 ``mcp_attach`` 只申报了 ``['K8s']``，但配置里
   实际还挂着 ``hermes-home``。GUI 用「已配置 / 申报数」当口径，分母被缩成 1、
   分子也是 1 → 显示绿色 1/1，把「漏申报」伪装成「全配好了」。
   修法：分母取端点库全集（见 ``_mcpEndpointScope``）。

2. **修复不纳管**：``fix_mcp_clients`` 只写客户端配置文件，从不回写
   ``client_mcp_attach``，于是申报、配置、面板三者长期脱节，点多少次
   「修复 MCP」都不会把漏申报的端点纳进来。
   修法：``_sync_client_attach`` 在修复后把本次落地的端点补进申报。

另外覆盖 Codex 重复条目（``hermes`` 与 ``hermes-unified`` 同 URL）的检测规则。
"""

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from mcp_fixer import _sync_client_attach  # noqa: E402
from mcp_inventory import McpEntry, duplicate_endpoint_entries  # noqa: E402


def _entry(key, url="", classification="unmanaged", endpoint_key=None, command=""):
    return McpEntry(
        key=key,
        url=url,
        command=command,
        args=[],
        classification=classification,
        endpoint_key=endpoint_key,
    )


class SyncClientAttachTest(unittest.TestCase):
    """申报同步（纳管）的边界。"""

    def test_adds_missing_endpoint(self):
        """申报缺 hermes-home 时补上 —— 就是 Codex 那个事故。"""
        tool = {"name": "Codex", "mcp_attach": ["K8s"]}
        out = _sync_client_attach({}, tool, ["K8s", "hermes-home"], dry_run=True)
        self.assertIsNotNone(out)
        self.assertEqual(out["added"], ["hermes-home"])
        self.assertEqual(out["attach"], ["K8s", "hermes-home"])

    def test_dry_run_never_marks_applied(self):
        """dry-run 只预览，状态必须是 dry-run，不能冒充已写入。"""
        tool = {"name": "Codex", "mcp_attach": ["K8s"]}
        out = _sync_client_attach({}, tool, ["hermes-home"], dry_run=True)
        self.assertEqual(out["status"], "dry-run")
        # 内存里的 tool 也不应被 dry-run 改动
        self.assertEqual(tool["mcp_attach"], ["K8s"])

    def test_no_change_returns_none(self):
        """已全部申报时不动，避免无谓写盘。"""
        tool = {"name": "Codex", "mcp_attach": ["K8s", "hermes-home"]}
        self.assertIsNone(_sync_client_attach({}, tool, ["K8s", "hermes-home"], dry_run=True))

    def test_never_removes_declared(self):
        """只增不减：某端点本次没落地，也不能把它从申报里删掉。

        申报表达「期望挂哪些」，删除会让用户明确要求的端点静默消失。
        """
        tool = {"name": "Codex", "mcp_attach": ["K8s", "hermes-home"]}
        # 本次只有 K8s 落地
        out = _sync_client_attach({}, tool, ["K8s"], dry_run=True)
        self.assertIsNone(out)  # 无新增 → 不写盘
        self.assertEqual(tool["mcp_attach"], ["K8s", "hermes-home"])

    def test_no_declaration_is_left_alone(self):
        """原本未声明 mcp_attach 的客户端不应被改成显式列表。

        端点库语义：未声明 = 挂全部端点。凭空写一份显式列表会把它从「自动」
        降级成「手动」，收窄未来新增端点的自动挂载。
        """
        tool = {"name": "WorkBuddy"}  # 无 mcp_attach
        self.assertIsNone(_sync_client_attach({}, tool, ["K8s", "hermes-home"], dry_run=True))
        self.assertNotIn("mcp_attach", tool)

    def test_empty_ready_keys_returns_none(self):
        """一个端点都没落地时不动申报。"""
        tool = {"name": "Codex", "mcp_attach": ["K8s"]}
        self.assertIsNone(_sync_client_attach({}, tool, [], dry_run=True))


class DuplicateEntryTest(unittest.TestCase):
    """重复条目检测：只认能安全判定的组。"""

    def test_detects_duplicate_with_single_attached(self):
        """Codex 实测形态：hermes(attached) + hermes-unified(unmanaged) 同 URL。"""
        url = "https://hermes-mcp.example.com/mcp"
        entries = [
            _entry("hermes-unified", url=url),
            _entry("hermes", url=url, classification="attached", endpoint_key="hermes-home"),
        ]
        groups = duplicate_endpoint_entries(entries, canonical_endpoint_key="hermes-home")
        self.assertEqual(len(groups), 1)
        self.assertEqual(groups[0]["keep"], "hermes")
        self.assertEqual(groups[0]["remove"], ["hermes-unified"])

    def test_no_duplicate_for_distinct_urls(self):
        entries = [
            _entry("K8s", url="https://k8s.example/mcp", classification="attached", endpoint_key="K8s"),
            _entry("hermes", url="https://hermes.example/mcp", classification="attached", endpoint_key="hermes-home"),
        ]
        self.assertEqual(duplicate_endpoint_entries(entries), [])

    def test_no_attached_means_no_action(self):
        """一组里没有 attached 时不动 —— 无法判断哪个才是对的。"""
        url = "https://x.example/mcp"
        entries = [_entry("a", url=url), _entry("b", url=url)]
        self.assertEqual(duplicate_endpoint_entries(entries), [])

    def test_multiple_attached_means_no_action(self):
        """多个 attached 同 URL 时不动 —— 同样无法安全判定保留者。"""
        url = "https://x.example/mcp"
        entries = [
            _entry("a", url=url, classification="attached", endpoint_key="A"),
            _entry("b", url=url, classification="attached", endpoint_key="B"),
        ]
        self.assertEqual(duplicate_endpoint_entries(entries), [])

    def test_legacy_not_treated_as_duplicate(self):
        """legacy 条目有独立退役流程，不能被「清理重复」顺手删掉。"""
        url = "https://x.example/mcp"
        entries = [
            _entry("old", url=url, classification="legacy"),
            _entry("new", url=url, classification="attached", endpoint_key="new"),
        ]
        groups = duplicate_endpoint_entries(entries)
        self.assertEqual(groups, [])

    def test_stdio_entries_ignored(self):
        """command 型（stdio）不参与判重：同命令不同参数可以是不同服务。"""
        entries = [
            _entry("a", url="", command="node", classification="attached", endpoint_key="A"),
            _entry("b", url="", command="node"),
        ]
        self.assertEqual(duplicate_endpoint_entries(entries), [])


if __name__ == "__main__":
    unittest.main()
