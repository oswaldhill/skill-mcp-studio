"""回归：Codex 的 hermes-unified 残留必须能被声明为 legacy 并清理。

背景（2026-11-22）：config.yaml 早先给 Codex 声明过 ``unified_name:
hermes-unified``，后来统一改用端点自身的 name（hermes）。注释里写明
「改名的副作用：先前写入的 hermes-unified 段会变成残留，切换必须按
『先写新名字、再删旧名字』的顺序进行」—— 但**这句副作用从未有对应实现**。

结果：hermes-unified 长期留在 Codex 配置里，与 hermes 指向同一 URL，
被 GUI 显示为「未纳管」，且清理逻辑完全不认识它（legacy 名单里没有）。

修法：在 config.yaml 的 Codex 条目上声明 ``legacy_names: [hermes-unified]``，
让既有的 --remove-legacy-mcp 安全链（解析→备份→重序列化→重解析校验→
原子写）能清掉它。

本测试锁定两件事：
1. 该声明存在，且只作用于 Codex（不误伤其他客户端）；
2. 声明确实能驱动清理，且清理后正典条目与凭据完整保留。
"""
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'core'))

from mcp_fixer import _merged_legacy_names, remove_mcp_entries_tool  # noqa: E402
from tool_registry import normalized_name  # noqa: E402

CONFIG = ROOT / 'config.yaml'

TOML_WITH_REMAINDER = '''[mcp_servers.node_repl]
command = "/path/to/node_repl"
args = []

[mcp_servers.K8s]
url = "https://k8s.example.test/mcp"

[mcp_servers.hermes]
url = "https://hermes.example.test/mcp"
http_headers = { Authorization = "Bearer placeholder" }

[mcp_servers.hermes.tools.hermes_continuity_auth_check]
approval_mode = "approve"

[mcp_servers.hermes-unified]
url = "https://hermes.example.test/mcp"
http_headers = { Authorization = "Bearer placeholder" }

[mcp_servers.hermes-unified.tools.tdai_knowledge]
approval_mode = "approve"
'''


def _tools():
    """从真实 config.yaml 读出 mcp_tools（跳过缺失可选依赖）。"""
    import yaml
    data = yaml.safe_load(CONFIG.read_text(encoding='utf-8'))
    return data.get('mcp_tools') or []


class ConfigDeclarationTest(unittest.TestCase):
    """config.yaml 层面的声明。"""

    def test_codex_declares_hermes_unified_as_legacy(self):
        codex = next(t for t in _tools() if normalized_name(t.get('name', '')) == 'codex')
        self.assertEqual(codex.get('legacy_names'), ['hermes-unified'])

    def test_codex_no_longer_declares_unified_name(self):
        """unified_name 已移除，正典 key 就是端点自身的 name。"""
        codex = next(t for t in _tools() if normalized_name(t.get('name', '')) == 'codex')
        self.assertIsNone(codex.get('unified_name'))

    def test_other_clients_not_given_that_legacy(self):
        """hermes-unified 只属 Codex 的历史残留，不能扩到别的客户端。"""
        for tool in _tools():
            if normalized_name(tool.get('name', '')) == 'codex':
                continue
            self.assertNotIn('hermes-unified', tool.get('legacy_names') or [],
                             tool.get('name'))


class MergeTest(unittest.TestCase):
    """legacy 名单合并：profile 级 + tool 级，顺序保持且去重。"""

    def test_tool_level_legacy_merged_after_profile(self):
        expected = {'legacy_names': ['hermes-nas']}
        tool = {'legacy_names': ['hermes-unified']}
        self.assertEqual(_merged_legacy_names(expected, tool),
                         ['hermes-nas', 'hermes-unified'])

    def test_duplicates_not_repeated(self):
        expected = {'legacy_names': ['x']}
        tool = {'legacy_names': ['x', 'y']}
        self.assertEqual(_merged_legacy_names(expected, tool), ['x', 'y'])


class RemovalTest(unittest.TestCase):
    """清理必须只删 legacy，不动正典条目与凭据。"""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.path = Path(self.temp.name) / 'config.toml'
        self.path.write_text(TOML_WITH_REMAINDER, encoding='utf-8')
        self.tool = {
            'name': 'Codex',
            'config_path': str(self.path),
            'format': 'toml',
            'mcp_key_path': ['mcp_servers'],
            'fix_supported': True,
        }

    def test_removes_only_legacy_and_keeps_canonical(self):
        result = remove_mcp_entries_tool(self.tool, ['hermes-unified'])
        self.assertEqual(result['status'], 'updated')
        text = self.path.read_text()
        self.assertNotIn('hermes-unified', text)
        self.assertIn('[mcp_servers.hermes]', text)
        self.assertIn('[mcp_servers.K8s]', text)
        self.assertIn('[mcp_servers.node_repl]', text)

    def test_keeps_canonical_headers_and_tools_subtable(self):
        remove_mcp_entries_tool(self.tool, ['hermes-unified'])
        text = self.path.read_text()
        self.assertIn('Bearer placeholder', text)
        self.assertIn('mcp_servers.hermes.tools.hermes_continuity_auth_check', text)

    def test_backup_created_before_write(self):
        result = remove_mcp_entries_tool(self.tool, ['hermes-unified'])
        self.assertTrue(result.get('backup'))
        self.assertTrue(Path(result['backup']).is_file())

    def test_second_run_is_unchanged(self):
        """幂等：清过一次后再清应报 unchanged，不重复写。"""
        remove_mcp_entries_tool(self.tool, ['hermes-unified'])
        again = remove_mcp_entries_tool(self.tool, ['hermes-unified'])
        self.assertEqual(again['status'], 'unchanged')

    def test_dry_run_does_not_write(self):
        before = self.path.read_text()
        result = remove_mcp_entries_tool(self.tool, ['hermes-unified'], dry_run=True)
        self.assertEqual(result['status'], 'dry-run')
        self.assertEqual(self.path.read_text(), before)

    def test_result_still_valid_toml(self):
        import tomllib
        remove_mcp_entries_tool(self.tool, ['hermes-unified'])
        parsed = tomllib.loads(self.path.read_text())
        self.assertEqual(sorted(parsed['mcp_servers']), ['K8s', 'hermes', 'node_repl'])


class IdempotentAfterCleanTest(unittest.TestCase):
    """清理后配置里不再有重复 URL —— 与 duplicate_endpoint_entries 的判据一致。"""

    def test_no_duplicate_after_removal(self):
        from mcp_inventory import McpEntry, duplicate_endpoint_entries
        clean = [
            McpEntry(key='K8s', url='https://k8s.example.test/mcp', command='',
                     args=[], classification='attached', endpoint_key='K8s'),
            McpEntry(key='hermes', url='https://hermes.example.test/mcp', command='',
                     args=[], classification='attached', endpoint_key='hermes-home'),
        ]
        self.assertEqual(duplicate_endpoint_entries(clean), [])


if __name__ == '__main__':
    unittest.main()
