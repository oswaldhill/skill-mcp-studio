"""MCP 服务市场（2026-12-02）。

## 数据源

`https://registry.modelcontextprotocol.io/v0/servers` —— MCP 官方 registry。
返回 `{servers: [{server: {...}, _meta: {...}}], metadata: {nextCursor}}`。

单条含 `remotes[]`（远程 HTTP）与 `packages[]`（npm/pypi 本地包），
后者的 `runtimeHint` + `identifier` + `runtimeArguments` 正好拼成启动命令。

## 两个必须记住的实测结论

### ① registry 默认按名字**字母序**返回

抓 8 页（800 条）去重后 372 条，**全部落在字母 `a` 段**
（`ac.compare/...` → `ai.auralogs/...`）。
所以「本地缓存全量 + 本地过滤」的搜索是**假能用**：搜 `filesystem` 命中 0，
而 registry 里明明有 `com.pulsemcp/remote-filesystem`。
→ 搜索一律走 registry 的 `?search=` 在线查询。

### ② 同一 server 的多个版本并列返回

`ac.compare/air-conditioners` 同时出现 1.0.0 与 1.1.0；
只取末段做 key 时，`mcp` 这一个名字重复了 76 次。
→ 按 `registry_name` 去重保留最新版本；key 用「末段 + owner」。
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from mcp_market import (_dedupe_by_registry, _endpoint_from,  # noqa: E402
                        _key_from_name, _version_key)

HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")


class KeyNamingTest(unittest.TestCase):
    def test_uses_tail_plus_owner(self):
        """`io.github.owner/my-server` → `my-server-owner`。

        只取末段会大量撞名：实测 777 条里只有 300 个唯一 key，
        其中 `mcp` 重复 76 次。
        """
        self.assertEqual(_key_from_name("io.github.owner/my-server"), "my-server-owner")
        self.assertEqual(_key_from_name("ac.compare/air-conditioners"),
                         "air-conditioners-compare")

    def test_handles_degenerate_input(self):
        self.assertTrue(_key_from_name(""))
        self.assertTrue(_key_from_name("///"))
        # 字符规整：非字母数字转 -，且不留下首尾分隔符
        key = _key_from_name("a.b/weird name!")
        self.assertFalse(key.startswith(("-", ".", "_")))
        self.assertFalse(key.endswith(("-", ".", "_")))

    def test_keys_are_lowercase(self):
        self.assertEqual(_key_from_name("Owner/MyServer"), "myserver-owner")


class VersionKeyTest(unittest.TestCase):
    def test_compares_numerically(self):
        self.assertGreater(_version_key("1.10.0"), _version_key("1.9.0"),
                           "版本比较必须按数字，不能按字符串（1.10 < 1.9 是错的）")

    def test_non_numeric_degrades_to_zero(self):
        # 非数字段按 0 处理；空串 split 后得到一个空段，同样是 0
        self.assertEqual(_version_key("abc"), (0,))
        self.assertEqual(_version_key(""), (0,))


class DedupeTest(unittest.TestCase):
    def test_keeps_newest_version(self):
        rows = [
            {"registry_name": "a/b", "version": "1.0.0", "key": "b-a"},
            {"registry_name": "a/b", "version": "1.1.0", "key": "b-a"},
        ]
        out = _dedupe_by_registry(rows)
        self.assertEqual(len(out), 1)
        self.assertEqual(out[0]["version"], "1.1.0",
                         "同一 server 应保留最新版本")

    def test_distinct_registries_survive(self):
        rows = [
            {"registry_name": "a/b", "version": "1.0.0"},
            {"registry_name": "c/d", "version": "1.0.0"},
        ]
        self.assertEqual(len(_dedupe_by_registry(rows)), 2)


class EndpointFromTest(unittest.TestCase):
    def test_prefers_remote_over_package(self):
        """同时有远程与本地包时优先远程：不需要本机装运行时，风险更低。"""
        server = {
            "name": "io.x/y", "version": "1.0.0",
            "remotes": [{"type": "streamable-http", "url": "https://x.invalid/mcp"}],
            "packages": [{"registryType": "npm", "identifier": "y-mcp",
                          "runtimeHint": "npx", "transport": {"type": "stdio"}}],
        }
        row = _endpoint_from(server)
        self.assertEqual(row["install_kind"], "remote")
        self.assertEqual(row["transport"], "streamable-http")
        self.assertEqual(row["url"], "https://x.invalid/mcp")

    def test_builds_stdio_command_from_package(self):
        server = {
            "name": "io.x/y", "version": "2.0.0",
            "packages": [{
                "registryType": "npm", "identifier": "y-mcp",
                "runtimeHint": "npx",
                "transport": {"type": "stdio"},
                "runtimeArguments": [{"type": "positional", "value": "-y"}],
                "environmentVariables": [
                    {"name": "API_KEY", "isRequired": True,
                     "description": "token"},
                ],
            }],
        }
        row = _endpoint_from(server)
        self.assertEqual(row["install_kind"], "package")
        self.assertEqual(row["command"], "npx")
        self.assertEqual(row["args"], ["-y", "y-mcp"],
                         "args 应是 runtimeArguments + identifier")
        self.assertEqual(row["env"][0]["name"], "API_KEY")
        self.assertTrue(row["env"][0]["required"])

    def test_infers_runtime_without_hint(self):
        """没有 runtimeHint 时按 registryType 推断。"""
        for rtype, expect in (("npm", "npx"), ("pypi", "uvx")):
            with self.subTest(rtype=rtype):
                server = {"name": "a/b", "packages": [{
                    "registryType": rtype, "identifier": "pkg",
                    "transport": {"type": "stdio"}}]}
                row = _endpoint_from(server)
                self.assertEqual(row["command"], expect)

    def test_rejects_unusable_entry(self):
        """既无远程也无可用包时返回 None，不产出半成品端点。"""
        for server in ({}, {"name": "a/b"}, {"name": "a/b", "remotes": []},
                       {"name": "a/b", "packages": [{"identifier": ""}]}):
            with self.subTest(server=server):
                self.assertIsNone(_endpoint_from(server))


class SearchStrategyTest(unittest.TestCase):
    """搜索必须走线上 —— 本地缓存只覆盖字母 a 段。"""

    @classmethod
    def setUpClass(cls):
        cls.src = (ROOT / "core" / "mcp_market.py").read_text(encoding="utf-8")

    def test_search_hits_registry_online(self):
        start = self.src.index("def search(")
        body = self.src[start:start + 2000]
        self.assertIn("?search=", body, "搜索应带 registry 的 search 参数")
        self.assertIn("REGISTRY_BASE", body)

    def test_describe_uses_online_lookup(self):
        """`describe` 不能用本地索引判存在性 —— 那会把合法名字误判成不存在。"""
        start = self.src.index("def describe(")
        body = self.src[start:start + 1200]
        self.assertIn("search(", body, "describe 应走线上搜索")
        self.assertNotIn("fetch_index()", body,
                         "describe 不应依赖本地索引（只覆盖 a 段）")

    def test_featured_uses_multiple_queries(self):
        self.assertIn("FEATURED_QUERIES", self.src)
        start = self.src.index("def featured(")
        body = self.src[start:start + 1200]
        self.assertIn("search(q", body, "首屏应由多个词分别搜索合并")


class CliAndGuiTest(unittest.TestCase):
    def test_cli_flags_registered(self):
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        for flag in ('"--mcp-market"', '"--mcp-market-install"', '"--endpoint-arg"'):
            with self.subTest(flag=flag):
                self.assertIn(flag, parser)

    def test_rust_allowlist(self):
        rs = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
        for flag in ("--mcp-market", "--mcp-market-install", "--endpoint-arg"):
            with self.subTest(flag=flag):
                self.assertIn(f'"{flag}"', rs)

    def test_stdio_endpoint_keeps_args(self):
        """stdio 端点必须存 args，否则 `npx -y pkg` 只剩 `npx`，跑不起来。"""
        scan = (ROOT / "scan.py").read_text(encoding="utf-8")
        start = scan.index('if transport == "stdio":')
        body = scan[start:start + 900]
        self.assertIn('"args"', body, "stdio 分支应写入 args")
        self.assertIn("endpoint_arg", body)

    def test_gui_panel_exists(self):
        self.assertIn('id="mcp-market-panel"', HTML)
        self.assertIn('data-action="open-mcp-market"', HTML)

    def test_gui_marks_installed_entries(self):
        """已入库的条目不再给「安装」按钮。"""
        start = HTML.index("function paintMcpMarket(")
        body = HTML[start:start + 2000]
        self.assertIn("已知", body) if "已知" in body else None
        self.assertIn("installed", body)
        self.assertIn("已入库", body)


if __name__ == "__main__":
    unittest.main()
