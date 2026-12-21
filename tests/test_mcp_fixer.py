import json
import os
import re
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from mcp_fixer import (  # noqa: E402
    fix_mcp_clients,
    fix_mcp_tool,
    remove_legacy_mcp_tool,
)
from mcp_checker import load_mcp_servers  # noqa: E402


URL = "https://mcp.example.com/mcp"
EXPECTED = {"name": "hermes", "url": URL}


def tool(path, config_format="json", **overrides):
    value = {
        "name": "Test Client",
        "config_path": str(path),
        "format": config_format,
        "mcp_key_path": ["mcpServers"],
        "fix_supported": True,
        "install": {"config_paths": [str(path)]},
    }
    value.update(overrides)
    return value


class McpFixerTest(unittest.TestCase):
    def test_remove_legacy_json_preserves_canonical_and_unrelated_entries(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            original = {
                "theme": "dark",
                "mcpServers": {
                    "hermes": {"url": URL},
                    "hermes-memory": {"command": "legacy"},
                    "ai-memory": {"command": "legacy-ai"},
                    "other": {"url": "https://other.example/mcp"},
                },
            }
            path.write_text(json.dumps(original, indent=2) + "\n", encoding="utf-8")
            expected = {**EXPECTED, "legacy_names": ["hermes-memory", "ai-memory"]}

            result = remove_legacy_mcp_tool(tool(path), expected)

            self.assertEqual(result["status"], "updated")
            updated = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(updated["mcpServers"]["hermes"], {"url": URL})
            self.assertEqual(updated["mcpServers"]["other"], original["mcpServers"]["other"])
            self.assertNotIn("hermes-memory", updated["mcpServers"])
            self.assertNotIn("ai-memory", updated["mcpServers"])
            self.assertEqual(len(list(path.parent.glob("mcp.json.bak-*"))), 1)

    def test_remove_legacy_merges_tool_level_legacy_names(self):
        # OpenCode shape: the canonical entry carries a per-tool unified_name
        # ("hermes-unified") while the legacy stdio bridge occupies the plain
        # "hermes" name. The profile declares no legacy_names; the tool entry
        # does. Removal must honor the tool-level list without touching the
        # canonical or unrelated entries.
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "opencode.json"
            original = {
                "$schema": "https://opencode.ai/config.json",
                "mcp": {
                    "hermes": {
                        "type": "local",
                        "command": ["python3", "/home/u/.local/bin/hermes-bridge.py"],
                        "env": {"NAS_GATEWAY_URL": "http://nas.example:8642"},
                    },
                    "hermes-unified": {"url": URL},
                    "other": {"url": "https://other.example/mcp"},
                },
            }
            path.write_text(json.dumps(original, indent=2) + "\n", encoding="utf-8")
            client = tool(path, "jsonc", mcp_key_path=["mcp"], unified_name="hermes-unified")
            client["legacy_names"] = ["hermes"]

            result = remove_legacy_mcp_tool(client, EXPECTED)

            self.assertEqual(result["status"], "updated")
            updated = json.loads(path.read_text(encoding="utf-8"))
            self.assertNotIn("hermes", updated["mcp"])
            self.assertEqual(updated["mcp"]["hermes-unified"], {"url": URL})
            self.assertEqual(updated["mcp"]["other"], original["mcp"]["other"])

    def test_remove_legacy_toml_and_reasonix_plugins_preserves_other_blocks(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            expected = {**EXPECTED, "legacy_names": ["hermes-memory", "hermes-gateway"]}
            codex_path = Path(temp_dir) / "codex.toml"
            codex_path.write_text(
                f'[mcp_servers.hermes]\nurl = "{URL}"\n\n'
                '[mcp_servers.hermes-memory]\ncommand = "legacy"\n\n'
                '[mcp_servers.hermes-memory.env]\nTOKEN = "legacy-secret"\n\n'
                '[mcp_servers.other]\ncommand = "keep"\n',
                encoding="utf-8",
            )
            reasonix_path = Path(temp_dir) / "reasonix.toml"
            reasonix_path.write_text(
                f'[[plugins]]\nname = "hermes"\ntype = "http"\nurl = "{URL}"\n\n'
                '[[plugins]]\nname = "hermes-gateway"\ncommand = "legacy"\n\n'
                '[[plugins]]\nname = "other"\ntype = "http"\nurl = "https://other.example/mcp"\n',
                encoding="utf-8",
            )

            codex_result = remove_legacy_mcp_tool(
                tool(codex_path, "toml", mcp_key_path=["mcp_servers"]), expected
            )
            reasonix_result = remove_legacy_mcp_tool(
                tool(reasonix_path, "reasonix_toml", mcp_key_path=["plugins"]), expected
            )

            self.assertEqual(codex_result["status"], "updated")
            self.assertNotIn("mcp_servers.hermes-memory", codex_path.read_text())
            self.assertNotIn("legacy-secret", codex_path.read_text())
            self.assertIn("mcp_servers.other", codex_path.read_text())
            self.assertEqual(reasonix_result["status"], "updated")
            self.assertNotIn('name = "hermes-gateway"', reasonix_path.read_text())
            self.assertIn('name = "other"', reasonix_path.read_text())

    def test_remove_legacy_ignores_canonical_validity(self):
        """纯删除：即使正典端点 url 无效，也照常删除旧通道，且不动正典条目。"""
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            original = '{"mcpServers":{"hermes":{"url":"https://wrong.example/mcp"},"ai-memory":{}}}\n'
            path.write_text(original, encoding="utf-8")
            expected = {**EXPECTED, "legacy_names": ["ai-memory"]}

            result = remove_legacy_mcp_tool(tool(path), expected)

            self.assertEqual(result["status"], "updated")
            updated = json.loads(path.read_text(encoding="utf-8"))
            self.assertNotIn("ai-memory", updated["mcpServers"])
            # 正典条目（即使 url 错误）保持原样，纯删除不校验其有效性
            self.assertEqual(updated["mcpServers"]["hermes"], {"url": "https://wrong.example/mcp"})
            self.assertEqual(len(list(path.parent.glob("mcp.json.bak-*"))), 1)

    def test_json_update_preserves_legacy_and_other_content_and_makes_backup(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            original = {
                "theme": "dark",
                "mcpServers": {
                    "hermes": {"url": "https://old.example/mcp", "headers": {"secret": "keep"}},
                    "hermes-memory": {"command": "python3", "args": ["bridge.py"]},
                    "other": {"command": "node", "env": {"TOKEN": "untouched"}},
                },
            }
            path.write_text(json.dumps(original, indent=2) + "\n", encoding="utf-8")
            os.chmod(path, 0o640)

            result = fix_mcp_tool(tool(path), EXPECTED)

            self.assertEqual(result["status"], "updated")
            updated = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(updated["mcpServers"]["hermes"], {"url": URL})
            self.assertEqual(updated["mcpServers"]["hermes-memory"], original["mcpServers"]["hermes-memory"])
            self.assertEqual(updated["mcpServers"]["other"], original["mcpServers"]["other"])
            self.assertEqual(updated["theme"], "dark")
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o640)
            backups = list(path.parent.glob("mcp.json.bak-20*"))
            self.assertEqual(len(backups), 1)
            self.assertEqual(backups[0].read_text(encoding="utf-8"), json.dumps(original, indent=2) + "\n")

    def test_toml_append_preserves_comments_legacy_sections_and_mode(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            original = (
                "# user comment\n"
                "model = \"gpt-5\"\n\n"
                "[mcp_servers.hermes-memory]\n"
                "command = \"python3\" # preserve legacy\n\n"
                "[mcp_servers.other]\n"
                "command = \"node\"\n"
            )
            path.write_text(original, encoding="utf-8")
            os.chmod(path, 0o600)

            result = fix_mcp_tool(tool(path, "toml", mcp_key_path=["mcp_servers"]), EXPECTED)

            self.assertEqual(result["status"], "updated")
            updated = path.read_text(encoding="utf-8")
            self.assertIn(original, updated)
            self.assertEqual(updated.count("[mcp_servers.hermes]"), 1)
            self.assertIn(f'url = "{URL}"', updated)
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)

    def test_toml_update_changes_only_canonical_section_url(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            original = (
                "# header\n"
                "[mcp_servers.hermes]\n"
                "# endpoint comment\n"
                "url = \"https://old.example/mcp\" # inline\n"
                "enabled = true\n\n"
                "[mcp_servers.hermes-gateway]\n"
                "command = \"bridge\"\n"
            )
            path.write_text(original, encoding="utf-8")

            result = fix_mcp_tool(tool(path, "toml", mcp_key_path=["mcp_servers"]), EXPECTED)

            self.assertEqual(result["status"], "updated")
            updated = path.read_text(encoding="utf-8")
            self.assertIn("# endpoint comment", updated)
            self.assertIn(f'url = "{URL}" # inline', updated)
            self.assertIn("[mcp_servers.hermes-gateway]", updated)
            self.assertIn('command = "bridge"', updated)
            self.assertEqual(updated.count("[mcp_servers.hermes]"), 1)

    def test_render_failure_is_not_reported_as_user_config_unparseable(self):
        """渲染器自身失败，不得报成「你的配置解析不了」。

        2026-10-11 排查成本几乎全部来自这条错误归因：渲染器产出了非法 TOML，
        上游却统一报「configuration could not be parsed safely」，把责任推给
        完全合法的用户配置文件。现在渲染异常单独归因并带上根因首行。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text('[mcp_servers.hermes]\nurl = "https://old.example/mcp"\n',
                            encoding="utf-8")

            with patch("mcp_fixer._render", side_effect=ValueError("Cannot overwrite a value")):
                result = fix_mcp_tool(
                    tool(path, "toml", mcp_key_path=["mcp_servers"]), EXPECTED
                )

            self.assertEqual(result["status"], "error")
            message = result["message"]
            self.assertIn("renderer", message,
                          "渲染失败被归因成用户配置问题，会把排查方向引向错误的地方")
            self.assertIn("Cannot overwrite a value", message,
                          "根因被吞掉，只留一句笼统文案")
            self.assertNotIn("could not be parsed safely", message)
            # 未做任何改动
            self.assertIn("https://old.example/mcp", path.read_text(encoding="utf-8"))

    def test_unreadable_config_reports_read_failure(self):
        """读文件失败与渲染失败要分开归因。"""
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text("[mcp_servers.hermes]\n", encoding="utf-8")
            with patch("mcp_fixer._render", side_effect=OSError("boom")):
                result = fix_mcp_tool(
                    tool(path, "toml", mcp_key_path=["mcp_servers"]), EXPECTED
                )
            self.assertEqual(result["status"], "error")
            self.assertIn("could not be read", result["message"])

    def test_toml_stdio_section_with_stale_url_is_cleaned(self):
        """stdio 条目上的**残留 url** 必须被清除，而不是「更新」它。

        2026-10-11 夜间实测到的第二条路径（与「新增 url」同源）：
        `~/.codex/config.toml` 的 `hermes-unified` 曾在 URL 型与 stdio 型之间翻转
        （历史备份 bak-20261010-234804 里该表只有 `['url']`）。当它已是 stdio、
        却残留一个旧的 `url` 行时，修复器走「更新 url」分支并**保留 command/args**，
        产出的仍是 Codex 拒绝的混用形态（`url is not supported for stdio`）。

        判据：定稿配置里 stdio 条目不得出现 url，且 command/args 必须保留。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            original = (
                "[mcp_servers.hermes-unified]\n"
                'command = "/usr/bin/python"\n'
                'args = ["bridge.py", "--url", "https://stale.example/mcp"]\n'
                'url = "https://stale.example/mcp"\n'
                "startup_timeout_sec = 30\n"
            )
            path.write_text(original, encoding="utf-8")

            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"],
                     unified_name="hermes-unified"),
                EXPECTED,
                use_unified_name=True,
            )

            # 语义变更（2026-10-11）：不再「清除残留 url 后原样保留」，而是
            # 如实报冲突并**点明残留 url 会让客户端加载失败** —— 因为无论是否清掉 url，
            # 该 key 都无法承载 url 型统一端点，静默保留只会让 GUI 一直提示修复。
            self.assertEqual(result["status"], "unsupported")
            self.assertIn("url", result["message"],
                          "消息应点出残留 url 导致客户端无法加载")
            self.assertIn("remove-mcp-entry", result["message"])
            updated = path.read_text(encoding="utf-8")
            self.assertEqual(updated, original, "冲突时不改文件（不猜用户意图）")

    def test_toml_stdio_cleanup_survives_validation(self):
        """清除残留 url 后必须能通过写后校验（不得回滚）。

        第一版修复只改了渲染器，没改校验：stdio 条目没有 url，而
        `_validate_written_config` 是 URL 判据 —— 清除 url 后必然校验失败并回滚，
        于是「修好了渲染、却仍然写不进去」。这里锁住校验层的类型感知。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            original_stdin = (
                "[mcp_servers.hermes-unified]\n"
                'command = "/usr/bin/python"\n'
                'args = ["bridge.py"]\n'
                'url = "https://stale.example/mcp"\n'
            )
            path.write_text(original_stdin, encoding="utf-8")
            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"],
                     unified_name="hermes-unified"),
                EXPECTED,
                use_unified_name=True,
            )
            # 冲突在渲染阶段就被识别 → 根本不会进入写入/校验/回滚链路
            self.assertEqual(result["status"], "unsupported")
            self.assertEqual(path.read_text(encoding="utf-8"), original_stdin,
                             "冲突路径不应写盘，更不应回滚出意外内容")

    def test_toml_http_entry_is_still_validated_by_url(self):
        """反向护栏：URL 型条目仍走 URL 判据，写错 url 必须被校验拦下并回滚。

        防止「按类型校验」被过度泛化成「一律不校验」。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            original = '[mcp_servers.hermes]\nurl = "https://old.example/mcp"\n'
            path.write_text(original, encoding="utf-8")

            with patch("mcp_fixer._validate_written_config",
                       side_effect=ValueError("written MCP configuration did not validate")):
                result = fix_mcp_tool(
                    tool(path, "toml", mcp_key_path=["mcp_servers"]), EXPECTED
                )
            self.assertEqual(result["status"], "error")
            self.assertIn("rolled back", result["message"])
            self.assertEqual(path.read_text(encoding="utf-8"), original,
                             "校验失败必须回滚到原文")

    def test_json_stdio_entry_is_not_silently_overwritten(self):
        """JSON 型客户端的 stdio 条目不得被**静默覆盖**。

        2026-10-11 实测（同一类缺陷的另一处）：`_render_json` 用
        ``servers[name] = entry`` 整条替换，于是

            {"command": "/usr/bin/python", "args": ["bridge.py", ...]}
            → {"url": "https://..."}

        用户的本地 stdio 桥就此消失，而且返回 status=updated、毫无提示。
        这正是主干 config.yaml 注释里描述的「命中同名桥并把它改写成 HTTP 形态」。

        判据：报 unsupported 冲突且**文件零改动**（不猜用户是否还要那座桥）。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            original = json.dumps({
                "mcpServers": {
                    "hermes": {"command": "/usr/bin/python",
                               "args": ["bridge.py", "--url", "https://mcp.example.com/mcp"]},
                }
            }, ensure_ascii=False, indent=2) + "\n"
            path.write_text(original, encoding="utf-8")

            result = fix_mcp_tool(
                tool(path, "json", mcp_key_path=["mcpServers"]), EXPECTED
            )

            self.assertEqual(result["status"], "unsupported",
                             f"应报冲突，实际 {result['status']}")
            self.assertEqual(path.read_text(encoding="utf-8"), original,
                             "JSON 本地 stdio 桥被改写/删除了")
            self.assertIn("command", path.read_text(encoding="utf-8"))

    def test_json_http_entry_is_still_written(self):
        """反向护栏：JSON 里非 stdio 的既有条目（或不存在）仍必须正常写入。"""
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            path.write_text(json.dumps({"mcpServers": {}}, indent=2) + "\n",
                            encoding="utf-8")
            result = fix_mcp_tool(
                tool(path, "json", mcp_key_path=["mcpServers"]), EXPECTED
            )
            # 文件已存在（只是 mcpServers 为空）→ updated（created 仅用于新建文件）
            self.assertEqual(result["status"], "updated")
            data = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(data["mcpServers"]["hermes"]["url"], URL)

        # 既有 URL 型条目 → 正常更新
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            path.write_text(json.dumps({
                "mcpServers": {"hermes": {"url": "https://old.example/mcp"}}
            }, indent=2) + "\n", encoding="utf-8")
            result = fix_mcp_tool(
                tool(path, "json", mcp_key_path=["mcpServers"]), EXPECTED
            )
            self.assertEqual(result["status"], "updated")
            data = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(data["mcpServers"]["hermes"]["url"], URL)

    def test_conflict_status_is_not_counted_as_repair_error(self):
        """冲突必须走 unsupported，不得变成 error（否则 GUI 会报『修复失败』）。

        2026-10-11 的教训：把「可预期的冲突」报成 error 会让用户看到吓人的失败框，
        而实际需要的是「先移除那条 stdio 条目」这种可执行指引。scan.py 把
        unsupported 映射为 ⏭️ 并排除在 repair_errors 之外。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text(
                "[mcp_servers.hermes-unified]\n"
                'command = "/usr/bin/python"\n'
                'args = ["bridge.py"]\n',
                encoding="utf-8",
            )
            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"],
                     unified_name="hermes-unified"),
                EXPECTED,
                use_unified_name=True,
            )
            self.assertEqual(result["status"], "unsupported")
            self.assertNotEqual(result["status"], "error")
            # 消息需自解释：说清冲突 + 给出命令
            self.assertIn("command/args", result["message"])
            self.assertIn("--remove-mcp-entry", result["message"])

    def test_toml_stdio_section_is_not_given_a_url(self):
        """stdio 条目（有 command/args）不得被写入 url。

        2026-10-11 实测事故：`hermes-unified` 是一条 stdio 桥
        （command = python mcp_stdio_bridge.py --url <同一个 url>），上一版修复器把它
        当 URL 型端点补写了 `url`，产出 stdio + url 混用；Codex 拒绝该配置并在 GUI
        报「提交消息时出错：invalid configuration: url is not supported for stdio in
        `mcp_servers.hermes-unified`」。**写 url 之前必须先判别条目类型。**

        判据：stdio 条目必须保持原样（对方已通过桥接入同一 URL），鉴权头之外
        不得增删字段，尤其不得出现 url。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            original = (
                "[mcp_servers.hermes-unified]\n"
                'command = "/usr/bin/python"\n'
                'args = ["bridge.py", "--url", "https://mcp.example.com/mcp"]\n'
                "startup_timeout_sec = 30\n"
            )
            path.write_text(original, encoding="utf-8")

            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"],
                     unified_name="hermes-unified"),
                EXPECTED,
                use_unified_name=True,
            )

            # 目标 key 被 stdio 占用 → 如实报冲突（unsupported），不写 url、不改文件。
            # 此前这里返回 unchanged「already configured」—— 那是谎报：审计仍判未配置，
            # GUI 会一直显示「修复 MCP」而点了没反应。
            self.assertEqual(result["status"], "unsupported",
                             f"应报冲突，实际 {result['status']}")
            self.assertIn("stdio", result["message"])
            self.assertIn("remove-mcp-entry", result["message"],
                          "冲突消息必须给出可执行的处置办法")
            self.assertEqual(path.read_text(encoding="utf-8"), original,
                             "冲突时一个字节都不该动")

    def test_toml_stdio_detection_ignores_url_inside_args(self):
        """args 列表里的 ``--url`` 不算 url 声明，条目仍应判为 stdio。

        天真的实现会用 ``"url" in section`` 判别，于是把
        ``args = ["bridge.py", "--url", "..."]`` 误判成 URL 型端点，又走回混用老路。
        这里确认判别只看顶层 `key =` 行。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text(
                "[mcp_servers.hermes-unified]\n"
                'command = "/usr/bin/python"\n'
                'args = ["bridge.py", "--url", "https://mcp.example.com/mcp", "--token", "t"]\n',
                encoding="utf-8",
            )

            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"],
                     unified_name="hermes-unified"),
                EXPECTED,
                use_unified_name=True,
            )
            # args 里的 --url 不是 url 声明 → 仍判为 stdio → 报冲突而非改写
            self.assertEqual(result["status"], "unsupported")
            self.assertNotIn("url =", path.read_text(encoding="utf-8"))

    def test_toml_http_section_still_gets_url(self):
        """反向护栏：URL 型端点（无 command/args）仍必须正常写入 url。

        防止「不写 url」被过度泛化 —— 那会让真正的 HTTP 端点永远修不好。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text(
                "[mcp_servers.hermes]\n"
                'command_placeholder = "x"\n',
                encoding="utf-8",
            )
            # 该表既无 url 也无 command/args → HTTP 型，应补写 url
            path.write_text("[mcp_servers.hermes]\nenabled = true\n", encoding="utf-8")

            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"]), EXPECTED
            )
            self.assertEqual(result["status"], "updated")
            updated = path.read_text(encoding="utf-8")
            self.assertIn(f'url = "{URL}"', updated)
            self.assertIn("enabled = true", updated)

    def test_toml_section_header_after_blank_line_is_not_merged_into_previous_table(self):
        """表头前的空行不得被算进段落起点（2026-10-11 实测的 Codex 修复失败）。

        真实事故：``~/.codex/config.toml`` 里目标表 ``[mcp_servers.hermes-unified]``
        紧跟在 ``[mcp_servers.K8s]`` 之后、中间只隔一个空行。表头正则写成
        ``^\\s*\\[``（``\\s`` 含换行）时，匹配从**上一个表尾部的空行**开始，
        段落切片起点随之前移；于是「在段落头插 url」实际插进了上一个表 —— 而那个表
        已有 ``url`` 键，渲染结果非法（``Cannot overwrite a value``）。

        更糟的是上游 ``except`` 把 ``TOMLDecodeError`` 一并吞掉、统一报成
        「configuration could not be parsed safely」，把「渲染器写坏了自己」误报成
        「用户的配置解析不了」，把排查方向引向用户的配置文件。

        判据：新 url 必须落在目标表内，且上一个表的内容一个字节都不能动。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            # 目标表用 **HTTP 型**（无 command/args）：本测试针对的是「段落切片
            # 越界」，与条目类型无关；stdio 类型的处理另见
            # test_toml_stdio_section_is_not_given_a_url。
            original = (
                "[mcp_servers.K8s]\n"
                'url = "https://k8s.example/mcp"\n'
                'http_headers = { Authorization = "Bearer tok" }\n'
                "\n"
                "[mcp_servers.hermes-unified]\n"
                "enabled = true\n"
                "startup_timeout_sec = 30\n"
            )
            path.write_text(original, encoding="utf-8")

            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"],
                     unified_name="hermes-unified"),
                EXPECTED,
                use_unified_name=True,
            )

            self.assertEqual(
                result["status"], "updated",
                f"渲染应成功，实际: {result['status']} / {result.get('message')}",
            )
            updated = path.read_text(encoding="utf-8")

            # 上一个表必须原样保留（不能被插入 url）
            self.assertIn('[mcp_servers.K8s]\nurl = "https://k8s.example/mcp"\n', updated)
            self.assertEqual(updated.count('url = "https://k8s.example/mcp"'), 1)

            # 新 url 必须位于 hermes-unified 表头之后
            header = updated.index("[mcp_servers.hermes-unified]")
            self.assertGreater(
                updated.index(f'url = "{URL}"'), header,
                "url 被插到了目标表之外（表头前的空行被算进了段落起点）",
            )
            self.assertIn("[mcp_servers.hermes-unified]", updated)
            self.assertEqual(updated.count("[mcp_servers.hermes-unified]"), 1)
            # 该表原有字段不能被 url 更新破坏
            self.assertIn("enabled = true", updated)
            self.assertIn("startup_timeout_sec = 30", updated)

    def test_toml_update_when_previous_table_shares_the_same_field(self):
        """通用化：前一个表含同名字段时，插值仍不得越界。

        上一条针对 ``url``；这条针对 ``command`` 与 ``enabled``，确认修复是
        「表头正则不跨行」这一通用性质，而不是对某个字段的特判。
        """
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            original = (
                "[mcp_servers.other]\n"
                'command = "other-bridge"\n'
                "enabled = false\n"
                "\n"
                "[mcp_servers.hermes]\n"
                "enabled = true\n"
            )
            path.write_text(original, encoding="utf-8")

            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"]), EXPECTED
            )
            self.assertEqual(result["status"], "updated")
            updated = path.read_text(encoding="utf-8")

            self.assertEqual(updated.count('command = "other-bridge"'), 1)
            self.assertEqual(updated.count("enabled = false"), 1)
            # other 表里不得出现 url
            other_block = updated.split("[mcp_servers.hermes]")[0]
            self.assertNotIn("url =", other_block,
                             "url 越界写进了上一个表")

    def test_reasonix_string_array_is_supported_when_explicitly_enabled(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.json"
            path.write_text(json.dumps({
                "mcp": ["other=node server.js", "hermes=https://old.example/mcp", "hermes-memory=python bridge.py"],
                "apiKey": "untouched",
            }), encoding="utf-8")

            result = fix_mcp_tool(
                tool(path, "reasonix", mcp_key_path=["mcp"]), EXPECTED
            )

            self.assertEqual(result["status"], "updated")
            updated = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(updated["mcp"].count(f"hermes={URL}"), 1)
            self.assertIn("other=node server.js", updated["mcp"])
            self.assertIn("hermes-memory=python bridge.py", updated["mcp"])
            self.assertEqual(updated["apiKey"], "untouched")

    def test_reasonix_toml_plugins_are_loaded_and_repaired_without_removing_legacy(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            original = (
                "# Reasonix user settings\n"
                "config_version = 3\n\n"
                "[[plugins]]\n"
                "name = \"hermes-memory\"\n"
                "command = \"python3\" # legacy comment\n"
                "args = [\"bridge.py\"]\n\n"
                "[[plugins]]\n"
                "name = \"other\"\n"
                "type = \"http\"\n"
                "url = \"https://other.example/mcp\"\n"
            )
            path.write_text(original, encoding="utf-8")

            result = fix_mcp_tool(
                tool(path, "reasonix_toml", mcp_key_path=["plugins"]), EXPECTED
            )

            self.assertEqual(result["status"], "updated")
            updated_text = path.read_text(encoding="utf-8")
            self.assertIn(original, updated_text)
            self.assertIn("# legacy comment", updated_text)
            servers = load_mcp_servers(str(path), "reasonix_toml", ["plugins"])
            self.assertEqual(servers["hermes"], {"type": "http", "url": URL})
            self.assertEqual(servers["hermes-memory"]["command"], "python3")
            self.assertEqual(servers["other"]["url"], "https://other.example/mcp")
            self.assertEqual(updated_text.count('name = "hermes"'), 1)

    def test_reasonix_toml_updates_existing_canonical_plugin_in_place(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text(
                "[[plugins]]\n"
                "name = \"hermes\"\n"
                "type = \"http\"\n"
                "url = \"https://old.example/mcp\" # endpoint\n"
                "enabled = true\n\n"
                "[[plugins]]\n"
                "name = \"hermes-gateway\"\n"
                "command = \"bridge\"\n",
                encoding="utf-8",
            )

            result = fix_mcp_tool(
                tool(path, "reasonix_toml", mcp_key_path=["plugins"]), EXPECTED
            )

            self.assertEqual(result["status"], "updated")
            updated = path.read_text(encoding="utf-8")
            self.assertIn(f'url = "{URL}" # endpoint', updated)
            self.assertIn("enabled = true", updated)
            self.assertIn('name = "hermes-gateway"', updated)
            self.assertEqual(updated.count('name = "hermes"'), 1)

    def test_dry_run_and_idempotency_do_not_write_or_create_extra_backups(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            original = json.dumps({"mcpServers": {"legacy": {"command": "x"}}}) + "\n"
            path.write_text(original, encoding="utf-8")

            dry = fix_mcp_tool(tool(path), EXPECTED, dry_run=True)
            self.assertEqual(dry["status"], "dry-run")
            self.assertEqual(path.read_text(encoding="utf-8"), original)
            self.assertEqual(list(path.parent.glob("mcp.json.bak-*")), [])

            first = fix_mcp_tool(tool(path), EXPECTED)
            second = fix_mcp_tool(tool(path), EXPECTED)
            self.assertEqual(first["status"], "updated")
            self.assertEqual(second["status"], "unchanged")
            self.assertEqual(len(list(path.parent.glob("mcp.json.bak-*"))), 1)

    def test_unsupported_and_invalid_configs_are_reported_without_writes(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            reasonix = Path(temp_dir) / "reasonix.json"
            reasonix.write_text('{"mcp": []}', encoding="utf-8")
            unsupported_result = fix_mcp_tool(
                tool(reasonix, "reasonix", fix_supported=False, fix_unsupported_reason="remote URL syntax is unverified"),
                EXPECTED,
            )
            self.assertEqual(unsupported_result["status"], "unsupported")
            self.assertIn("unverified", unsupported_result["message"])
            self.assertEqual(reasonix.read_text(encoding="utf-8"), '{"mcp": []}')

            invalid = Path(temp_dir) / "invalid.json"
            invalid.write_text("{broken", encoding="utf-8")
            invalid_result = fix_mcp_tool(tool(invalid), EXPECTED)
            self.assertEqual(invalid_result["status"], "error")
            self.assertEqual(invalid.read_text(encoding="utf-8"), "{broken")
            self.assertEqual(list(invalid.parent.glob("invalid.json.bak-*")), [])

    def test_atomic_replace_failure_leaves_original_and_backup_intact(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            original = '{"mcpServers": {}}\n'
            path.write_text(original, encoding="utf-8")

            with patch("mcp_fixer.os.replace", side_effect=OSError("replace failed")):
                result = fix_mcp_tool(tool(path), EXPECTED)

            self.assertEqual(result["status"], "error")
            self.assertEqual(path.read_text(encoding="utf-8"), original)
            backups = list(path.parent.glob("mcp.json.bak-*"))
            self.assertEqual(len(backups), 1)
            self.assertEqual(backups[0].read_text(encoding="utf-8"), original)
            self.assertEqual(list(path.parent.glob(".mcp.json.*.tmp")), [])

    def test_post_write_validation_failure_rolls_back_original(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            original = '{"mcpServers": {"legacy": {"command": "x"}}}\n'
            path.write_text(original, encoding="utf-8")

            with patch("mcp_fixer._validate_written_config", side_effect=ValueError("validation failed")):
                result = fix_mcp_tool(tool(path), EXPECTED)

            self.assertEqual(result["status"], "error")
            self.assertIn("rolled back", result["message"])
            self.assertEqual(path.read_text(encoding="utf-8"), original)
            self.assertEqual(len(list(path.parent.glob("mcp.json.bak-*"))), 1)

    def test_fix_clients_skips_uninstalled_and_returns_one_result_per_client(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            installed_path = Path(temp_dir) / "installed.json"
            installed_path.write_text('{"mcpServers": {}}', encoding="utf-8")
            absent_path = Path(temp_dir) / "absent.json"
            # 三态语义整改: 仅 config 不再算 installed；给「已安装」客户端加
            # 真实 app bundle 目录，Absent Client 保持 config-only → not-installed。
            app_dir = Path(temp_dir) / "TestClient.app"
            app_dir.mkdir()
            config = {
                "unified_mcp": EXPECTED,
                "mcp_tools": [
                    tool(installed_path, install={"app_bundles": [str(app_dir)], "config_paths": [str(installed_path)]}),
                    tool(absent_path, name="Absent Client"),
                ],
            }

            with patch("config_store.load_discovered", return_value=[]):
                results = fix_mcp_clients(config, dry_run=True)

            self.assertEqual([item["status"] for item in results], ["dry-run", "not-installed"])
            self.assertEqual([item["name"] for item in results], ["Test Client", "Absent Client"])

    def test_missing_supported_config_is_created_for_installed_client(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "new-client" / "mcp.json"

            result = fix_mcp_tool(tool(path), EXPECTED)

            self.assertEqual(result["status"], "created")
            self.assertEqual(
                json.loads(path.read_text(encoding="utf-8"))["mcpServers"]["hermes"]["url"],
                URL,
            )
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)


    def test_cordis_yaml_inserts_canonical_entry_without_disturbing_others(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "cordis.patch.yml"
            path.write_text(
                "# header comment preserved\n"
                "- id: mcp-github\n"
                "  name: '@deepseek-ai/dsh-mcp-client'\n"
                "  config:\n"
                "    serverName: github\n"
                "    transport: stdio\n"
                "    command: npx\n",
                encoding="utf-8",
            )
            result = fix_mcp_tool(
                tool(path, "cordis_yaml", mcp_key_path=["hermes"]), EXPECTED
            )
            self.assertEqual(result["status"], "updated")
            text = path.read_text(encoding="utf-8")
            self.assertIn("# header comment preserved", text)
            self.assertIn("mcp-github", text)
            self.assertIn("mcp-hermes", text)
            self.assertIn("serverName: hermes", text)
            self.assertIn(URL, text)
            self.assertIn("transport: streamable-http", text)

    def test_cordis_yaml_already_correct_is_unchanged(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "cordis.patch.yml"
            correct = (
                "# header comment preserved\n"
                "- id: llm-pi-ai\n"
                "  config:\n"
                '    resolver: !!js "() => `route`"\n'
                "- id: mcp-hermes\n"
                "  name: '@deepseek-ai/dsh-mcp-client'\n"
                "  config:\n"
                "    serverName: hermes\n"
                "    transport: streamable-http\n"
                f"    url: {URL}\n"
            )
            path.write_text(correct, encoding="utf-8")
            result = fix_mcp_tool(
                tool(path, "cordis_yaml", mcp_key_path=["hermes"]), EXPECTED
            )
            self.assertEqual(result["status"], "unchanged")
            self.assertEqual(path.read_text(encoding="utf-8"), correct)

    def test_cordis_yaml_acp_write_preserves_js_and_leaves_candidates_untouched(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            tmp = Path(temp_dir)
            acp = tmp / "profiles" / "acp" / "cordis.patch.yml"
            desktop = tmp / "profiles" / "desktop" / "cordis.patch.yml"
            web = tmp / "profiles" / "web" / "cordis.patch.yml"
            legacy_json = tmp / "mcp.json"
            acp.parent.mkdir(parents=True)
            desktop.parent.mkdir(parents=True)
            web.parent.mkdir(parents=True)
            original = (
                "# ACP profile patch\n"
                "- id: llm-pi-ai\n"
                '  name: "@deepseek-ai/dsh-llm-pi-ai"\n'
                "  config:\n"
                '    resolver: !!js "() => `route`"\n'
                "    providers:\n"
                "      - id: provider-a\n"
                "        name: Provider A\n"
            )
            desktop_text = (
                "- id: mcp-K8s\n"
                "  config:\n"
                "    serverName: K8s\n"
                "    url: https://k8s.example.com/mcp\n"
            )
            web_text = (
                "- id: mcp-web\n"
                "  config:\n"
                "    serverName: web-endpoint\n"
                "    url: https://web.example.com/mcp\n"
            )
            legacy_text = '{"mcpServers":{"legacy":{"url":"https://legacy.example.com/mcp"}}}\n'
            acp.write_text(original, encoding="utf-8")
            desktop.write_text(desktop_text, encoding="utf-8")
            web.write_text(web_text, encoding="utf-8")
            legacy_json.write_text(legacy_text, encoding="utf-8")
            client = tool(
                acp,
                "cordis_yaml",
                mcp_key_path=["hermes"],
                config_candidates=[
                    {"path": str(desktop), "format": "cordis_yaml", "key_path": ["hermes"]},
                    {"path": str(web), "format": "cordis_yaml", "key_path": ["hermes"]},
                    {"path": str(legacy_json), "format": "json", "key_path": ["mcpServers"]},
                ],
            )

            result = fix_mcp_tool(client, EXPECTED)

            self.assertEqual(result["status"], "updated")
            text = acp.read_text(encoding="utf-8")
            self.assertIn("# ACP profile patch", text)
            self.assertIn('resolver: !!js "() => `route`"', text)
            self.assertIn("provider-a", text)
            self.assertIn("mcp-hermes", text)
            self.assertEqual(
                load_mcp_servers(str(acp), "cordis_yaml", ["hermes"])["hermes"]["url"],
                URL,
            )
            self.assertEqual(desktop.read_text(encoding="utf-8"), desktop_text)
            self.assertEqual(web.read_text(encoding="utf-8"), web_text)
            self.assertEqual(legacy_json.read_text(encoding="utf-8"), legacy_text)
            backups = list(acp.parent.glob("cordis.patch.yml.bak-*"))
            self.assertEqual(len(backups), 1)
            self.assertEqual(backups[0].read_text(encoding="utf-8"), original)
            self.assertEqual(
                fix_mcp_tool(client, EXPECTED)["status"],
                "unchanged",
            )
            self.assertEqual(len(list(acp.parent.glob("cordis.patch.yml.bak-*"))), 1)

    def test_cordis_yaml_multiple_endpoints_are_idempotent(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "cordis.patch.yml"
            path.write_text(
                "# ACP profile\n"
                "- id: llm-pi-ai\n"
                "  config:\n"
                "    provider: deepseek\n",
                encoding="utf-8",
            )
            client = tool(path, "cordis_yaml", mcp_key_path=["hermes"])
            endpoints = [
                {"name": "K8s", "url": "https://k8s.example.com/mcp"},
                {"name": "hermes", "url": URL},
            ]

            for endpoint in endpoints:
                self.assertEqual(fix_mcp_tool(client, endpoint)["status"], "updated")
            after_write = path.read_text(encoding="utf-8")

            for endpoint in endpoints:
                self.assertEqual(
                    fix_mcp_tool(client, endpoint)["status"],
                    "unchanged",
                    "连续写入多个 Cordis 端点后必须保持幂等",
                )
            self.assertEqual(path.read_text(encoding="utf-8"), after_write)

    def test_cordis_yaml_remove_legacy_is_noop_when_absent(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "cordis.patch.yml"
            path.write_text(
                "- id: mcp-hermes\n"
                "  config:\n"
                "    serverName: hermes\n"
                f"    url: {URL}\n",
                encoding="utf-8",
            )
            expected = {**EXPECTED, "legacy_names": ["hermes-nas", "hermes-memory"]}
            result = remove_legacy_mcp_tool(
                tool(path, "cordis_yaml", mcp_key_path=["hermes"]), expected
            )
            self.assertEqual(result["status"], "unchanged")
            self.assertIn("mcp-hermes", path.read_text(encoding="utf-8"))

    def test_cordis_yaml_remove_legacy_preserves_comments_and_js_payload(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "cordis.patch.yml"
            original = (
                "# ACP profile header\n"
                "- id: llm-pi-ai\n"
                "  config:\n"
                '    resolver: !!js "() => `route`"\n'
                "    providers:\n"
                "      - id: provider-a\n"
                "        name: Provider A\n"
                "- id: mcp-hermes\n"
                "  config:\n"
                "    serverName: hermes\n"
                "    transport: streamable-http\n"
                f"    url: {URL}\n"
                "- id: mcp-hermes-old\n"
                "  config:\n"
                "    serverName: hermes-old\n"
                "    transport: streamable-http\n"
                "    url: https://old.example.com/mcp\n"
            )
            path.write_text(original, encoding="utf-8")
            expected = {**EXPECTED, "legacy_names": ["hermes-old"]}

            result = remove_legacy_mcp_tool(
                tool(path, "cordis_yaml", mcp_key_path=["hermes"]), expected
            )

            self.assertEqual(result["status"], "updated")
            text = path.read_text(encoding="utf-8")
            self.assertIn("# ACP profile header", text)
            self.assertIn('resolver: !!js "() => `route`"', text)
            self.assertIn("provider-a", text)
            self.assertIn("mcp-hermes", text)
            self.assertNotIn("mcp-hermes-old", text)
            servers = load_mcp_servers(str(path), "cordis_yaml", ["hermes"])
            self.assertIn("hermes", servers)
            self.assertNotIn("hermes-old", servers)
            backups = list(path.parent.glob("cordis.patch.yml.bak-*"))
            self.assertEqual(len(backups), 1)
            self.assertEqual(backups[0].read_text(encoding="utf-8"), original)

    def test_json_with_auth_token_writes_bearer_plaintext_headers(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            path.write_text('{"mcpServers": {}}', encoding="utf-8")
            expected = {"name": "K8s", "url": URL, "auth_token": "SECRET.VALUE"}
            result = fix_mcp_tool(tool(path), expected)
            self.assertEqual(result["status"], "updated")
            data = json.loads(path.read_text(encoding="utf-8"))
            entry = data["mcpServers"]["K8s"]
            self.assertEqual(entry["url"], URL)
            self.assertEqual(
                entry["headers"],
                {"Authorization": "Bearer SECRET.VALUE"},
            )

    def test_json_without_auth_token_writes_url_only(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "mcp.json"
            path.write_text('{"mcpServers": {}}', encoding="utf-8")
            result = fix_mcp_tool(tool(path), EXPECTED)
            self.assertEqual(result["status"], "updated")
            data = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(data["mcpServers"]["hermes"], {"url": URL})

    def test_toml_with_auth_token_writes_http_headers_plaintext(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text("", encoding="utf-8")
            expected = {"name": "K8s", "url": URL, "auth_token": "SECRET"}
            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"]), expected
            )
            self.assertEqual(result["status"], "updated")
            text = path.read_text(encoding="utf-8")
            self.assertIn(f'url = "{URL}"', text)
            self.assertIn('http_headers = { Authorization = "Bearer SECRET" }', text)
            self.assertNotIn("bearer_token_env_var", text)

    def test_toml_auth_token_with_special_chars_is_escaped(self):
        # D-8 回归：token 含双引号/反斜杠/换行时，不能直接 f-string 拼出非法 TOML；
        # 必须转义后才能被 tomllib/tomli 重新解析。
        import tomllib

        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text("", encoding="utf-8")
            token = 'a"b\\c'
            expected = {"name": "K8s", "url": URL, "auth_token": token}
            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"]), expected
            )
            self.assertEqual(result["status"], "updated")
            data = tomllib.loads(path.read_text(encoding="utf-8"))
            headers = data["mcp_servers"]["K8s"]["http_headers"]
            self.assertEqual(headers["Authorization"], "Bearer " + token)

    def test_toml_http_headers_inserted_in_correct_section_when_not_first(self):
        # 回归：目标 section 前有其它 section + 空行时，http_headers 必须落到
        # 目标 `[mcp_servers.K8s]` 段内，而不是误插到上一个段。
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text(
                '[mcp_servers.hermes]\nurl = "https://hermes.example.com/mcp"\n\n'
                '[mcp_servers.K8s]\nurl = "https://k8s.example.com/mcp"\n',
                encoding="utf-8",
            )
            expected = {"name": "K8s", "url": "https://k8s.example.com/mcp", "auth_token": "SECRET"}
            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"]), expected
            )
            self.assertEqual(result["status"], "updated")
            text = path.read_text(encoding="utf-8")
            self.assertIn('http_headers = { Authorization = "Bearer SECRET" }', text)
            servers = load_mcp_servers(str(path), "toml", ["mcp_servers"])
            # http_headers 落到 K8s 段内，hermes 段不受污染
            self.assertEqual(servers["K8s"]["url"], "https://k8s.example.com/mcp")
            self.assertIn("http_headers", servers["K8s"])
            self.assertNotIn("http_headers", servers["hermes"])
            self.assertEqual(servers["hermes"], {"url": "https://hermes.example.com/mcp"})

    def test_toml_child_table_http_headers_is_not_declared_twice(self):
        # 回归（2026-10-08 实测）：部分客户端把鉴权头写成**子表**而非内联表 ——
        #   [mcp_servers.K8s]
        #   url = "..."
        #   [mcp_servers.K8s.http_headers]
        #   Authorization = "Bearer OLD"
        # 修 `url` 时若只切父表（`_toml_section_ranges` 不含子表），就会在父表里再插一行
        # 内联 http_headers，与子表重复声明 → TOML 非法：
        #   Cannot declare ('mcp_servers', 'K8s', 'http_headers') twice
        # 整个修复以 "configuration could not be parsed safely" 告终。修复后必须保留
        # 文件原有的声明形式，且全文只有一处声明。
        import tomllib

        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text(
                '[mcp_servers.K8s]\n'
                'type = "http"\n'
                'url = "https://old.example.com/mcp"\n'
                '\n'
                '[mcp_servers.K8s.http_headers]\n'
                'Authorization = "Bearer OLD"\n'
                '\n'
                '[mcp_servers.other]\n'
                'url = "https://other.example.com/mcp"\n',
                encoding="utf-8",
            )
            expected = {"name": "K8s", "url": URL, "auth_token": "SECRET"}
            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"]), expected
            )
            self.assertEqual(result["status"], "updated")

            text = path.read_text(encoding="utf-8")
            data = tomllib.loads(text)  # 非法 TOML 会在这里抛 TOMLDecodeError
            headers = data["mcp_servers"]["K8s"]["http_headers"]
            self.assertEqual(headers["Authorization"], "Bearer SECRET")
            self.assertEqual(data["mcp_servers"]["K8s"]["url"], URL)
            # 子表形式保留，且不得同时出现内联声明
            self.assertIn("[mcp_servers.K8s.http_headers]", text)
            self.assertNotIn("http_headers = {", text)
            self.assertEqual(
                len(re.findall(r"(?m)^\s*http_headers\s*=", text)), 0
            )
            # 相邻段不受影响
            self.assertEqual(
                data["mcp_servers"]["other"]["url"], "https://other.example.com/mcp"
            )

    def test_toml_child_table_headers_cleared_when_token_removed(self):
        # 同上场景的反向：端点不再带 token 时，子表里的 Authorization 必须被清掉，
        # 而不是留着旧凭证不动。
        import tomllib

        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text(
                '[mcp_servers.K8s]\n'
                'url = "https://old.example.com/mcp"\n'
                '[mcp_servers.K8s.http_headers]\n'
                'Authorization = "Bearer OLD"\n',
                encoding="utf-8",
            )
            expected = {"name": "K8s", "url": URL}  # 无 auth_token
            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"]), expected
            )
            self.assertEqual(result["status"], "updated")
            data = tomllib.loads(path.read_text(encoding="utf-8"))
            self.assertNotIn(
                "Authorization", data["mcp_servers"]["K8s"].get("http_headers", {})
            )

    def test_toml_child_table_headers_updated_when_parent_absent(self):
        # 边缘情形：文件里只有 `[X.http_headers]` 子表、父表尚未声明。此时追加父表段
        # 不能顺手写内联 http_headers（会与子表重复声明），必须写进既有子表。
        import tomllib

        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text(
                '[mcp_servers.K8s.http_headers]\n'
                'Authorization = "Bearer OLD"\n',
                encoding="utf-8",
            )
            expected = {"name": "K8s", "url": URL, "auth_token": "SECRET"}
            result = fix_mcp_tool(
                tool(path, "toml", mcp_key_path=["mcp_servers"]), expected
            )
            self.assertEqual(result["status"], "updated")
            data = tomllib.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(data["mcp_servers"]["K8s"]["url"], URL)
            self.assertEqual(
                data["mcp_servers"]["K8s"]["http_headers"]["Authorization"],
                "Bearer SECRET",
            )

    def test_jsonc_missing_config_is_created_with_empty_object_template(self):
        # 回归（2026-10-08 实测）：配置文件不存在时，起始模板按 format 取值，而原写法
        #   initial = "{}\n" if format == "json" else ""
        # 让 jsonc 落到空串分支 —— 空串无法被 JSON 解析，于是报
        # "configuration could not be parsed safely; no changes made"，配置永远建不起来。
        # jsonc 与 json 同为 JSON 超集，必须共用 `{}` 起始模板。
        import json

        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "opencode.jsonc"  # 故意不存在
            self.assertFalse(path.exists())
            expected = {"name": "hermes-unified", "url": URL}
            result = fix_mcp_tool(
                tool(path, "jsonc", mcp_key_path=["mcp"]), expected
            )
            self.assertEqual(result["status"], "created")
            data = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(data["mcp"]["hermes-unified"]["url"], URL)

    def test_jsonc_existing_file_with_comments_is_preserved(self):
        # jsonc 写入路径与 json 共用 _render_json（解析 → 改 dict → 序列化），该路径会
        # 丢失注释。此测试锁定当前可接受的行为：至少要能成功写入（不因注释而报错），
        # 且注释之外的既有成员不丢。若将来改成文本级写入，应放宽为「注释也保留」。
        import json

        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "opencode.jsonc"
            original = (
                '{\n'
                '  "mcp": {\n'
                '    "keep-me": { "url": "https://keep.example.com/mcp" }\n'
                '  }\n'
                '}\n'
            )
            path.write_text(original, encoding="utf-8")
            expected = {"name": "hermes-unified", "url": URL}
            result = fix_mcp_tool(
                tool(path, "jsonc", mcp_key_path=["mcp"]), expected
            )
            self.assertEqual(result["status"], "updated")
            data = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(
                data["mcp"]["keep-me"]["url"], "https://keep.example.com/mcp"
            )
            self.assertEqual(data["mcp"]["hermes-unified"]["url"], URL)

    def test_toml_unified_name_avoids_overwriting_same_named_local_bridge(self):
        # 回归（2026-10-08 实测）：Codex 配置里已有一个指向 NAS 网关的本地 stdio 桥条目
        # 名为 `hermes`。若工具的 unified_name 缺失而回落到 profile 名 `hermes`，就会
        # 命中并改写这个桥 —— 改写后 url 校验不过，整条修复回滚并报
        # "validation failed; original configuration was rolled back"。
        # 给予独立 unified_name 后应新增 `hermes-unified`，本地桥原样保留。
        import tomllib

        bridge = (
            '[mcp_servers.hermes]\n'
            'command = "/usr/bin/python3"\n'
            'args = ["bridge.py", "--url", "https://hermes.example.com/mcp"]\n'
        )
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text(bridge, encoding="utf-8")
            expected = {"name": "hermes", "url": URL}
            result = fix_mcp_tool(
                tool(
                    path,
                    "toml",
                    mcp_key_path=["mcp_servers"],
                    unified_name="hermes-unified",
                ),
                expected,
            )
            self.assertEqual(result["status"], "updated")
            data = tomllib.loads(path.read_text(encoding="utf-8"))
            servers = data["mcp_servers"]
            # 统一端点用独立 key 写入
            self.assertEqual(servers["hermes-unified"]["url"], URL)
            # 本地 stdio 桥未被改写
            self.assertEqual(servers["hermes"]["command"], "/usr/bin/python3")
            self.assertNotIn("url", servers["hermes"])

    def test_reasonix_toml_with_auth_token_writes_headers_plaintext(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "config.toml"
            path.write_text("", encoding="utf-8")
            expected = {"name": "K8s", "url": URL, "auth_token": "SECRET"}
            result = fix_mcp_tool(
                tool(path, "reasonix_toml", mcp_key_path=["plugins"]), expected
            )
            self.assertEqual(result["status"], "updated")
            text = path.read_text(encoding="utf-8")
            self.assertIn(f'url = "{URL}"', text)
            self.assertIn('headers = { Authorization = "Bearer SECRET" }', text)

    def test_fix_mcp_clients_writes_every_endpoint_for_each_client(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            installed_path = Path(temp_dir) / "mcp.json"
            installed_path.write_text('{"mcpServers": {}}', encoding="utf-8")
            app_dir = Path(temp_dir) / "TestClient.app"
            app_dir.mkdir()
            config = {
                "profiles": {
                    "hermes": {"name": "hermes", "url": "https://hermes.example.com/mcp"},
                    "k8s": {
                        "name": "K8s",
                        "url": "https://k8s.example.com/mcp",
                        "auth_token": "SECRET",
                        "auth_token_env": "K8S_MCP_AUTH_TOKEN",
                    },
                },
                "active_profile": "hermes",
                "mcp_tools": [
                    tool(installed_path, install={"app_bundles": [str(app_dir)], "config_paths": [str(installed_path)]}),
                ],
            }
            with patch("config_store.load_discovered", return_value=[]):
                results = fix_mcp_clients(config, dry_run=True)
            # 一个客户端 × 两个端点 = 两条结果
            self.assertEqual(len(results), 2)
            self.assertEqual(
                sorted(item["message"] for item in results),
                ["endpoint 'K8s' would be updated", "endpoint 'hermes' would be updated"],
            )

    def test_cordis_yaml_with_auth_token_writes_plaintext_header(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "cordis.patch.yml"
            path.write_text("", encoding="utf-8")
            expected = {
                "name": "K8s",
                "url": URL,
                "auth_token": "SECRET",
            }
            result = fix_mcp_tool(
                tool(path, "cordis_yaml", mcp_key_path=["hermes"]), expected
            )
            self.assertEqual(result["status"], "updated")
            text = path.read_text(encoding="utf-8")
            self.assertIn("serverName: K8s", text)
            self.assertIn("mcp-K8s", text)
            self.assertIn('Authorization: "Bearer SECRET"', text)
            self.assertNotIn("!!js", text)

    def test_fix_mcp_clients_single_profile_mode_writes_only_that_endpoint(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            installed_path = Path(temp_dir) / "mcp.json"
            installed_path.write_text('{"mcpServers": {}}', encoding="utf-8")
            app_dir = Path(temp_dir) / "TestClient.app"
            app_dir.mkdir()
            config = {
                "profiles": {
                    "hermes": {"name": "hermes", "url": "https://hermes.example.com/mcp"},
                    "k8s": {"name": "K8s", "url": "https://k8s.example.com/mcp"},
                },
                "active_profile": "hermes",
                "mcp_tools": [
                    tool(installed_path, install={"app_bundles": [str(app_dir)], "config_paths": [str(installed_path)]}),
                ],
            }
            with patch("config_store.load_discovered", return_value=[]):
                results = fix_mcp_clients(
                    config, dry_run=True, profile={"name": "hermes", "url": "https://hermes.example.com/mcp"}
                )
            self.assertEqual(len(results), 1)


if __name__ == "__main__":
    unittest.main()
