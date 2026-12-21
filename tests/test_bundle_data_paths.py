"""打包模式下的用户数据落点回归。

onedir CLI 位于已签名的 ``.app`` 包体内。任何运行时状态、缓存或日志若按
``__file__`` 拼``../data/``，都会写进包体并破坏 ``codesign`` 校验。
这里统一锁定：frozen 模式下所有可写数据路径都进入用户数据目录。
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
CORE = ROOT / "core"
sys.path.insert(0, str(CORE))

import _bundle  # noqa: E402
import change_tracker  # noqa: E402
import config_porter  # noqa: E402
import config_store  # noqa: E402
import dsh_plugins  # noqa: E402
import dsh_market  # noqa: E402
import ignored_changes  # noqa: E402
import market_sources  # noqa: E402
import mcp_market  # noqa: E402
import rules_shared  # noqa: E402
import scanner  # noqa: E402
import skill_market  # noqa: E402
import snapshot_diff  # noqa: E402
import tool_path_overrides  # noqa: E402
import webdav_sync  # noqa: E402


class FrozenUserDataPathTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.user_data = Path(self._tmp.name) / "user-data"
        self._p1 = mock.patch.object(_bundle, "is_frozen", return_value=True)
        self._p2 = mock.patch.object(_bundle, "_app_data_root", return_value=self.user_data)
        self._p1.start()
        self._p2.start()

    def tearDown(self):
        self._p2.stop()
        self._p1.stop()
        self._tmp.cleanup()

    def assert_user_file(self, actual, filename: str) -> None:
        path = Path(actual).resolve()
        self.assertEqual(path, (self.user_data / filename).resolve())
        self.assertNotIn(CORE.resolve(), path.parents)

    def test_discovered_and_snapshot_paths(self):
        self.assert_user_file(
            scanner._resolve_discovered_file(), "discovered_tools.yaml"
        )
        self.assert_user_file(
            snapshot_diff._resolve_snapshot_path(), "last_snapshot.yaml"
        )
        self.assert_user_file(
            config_store._discovered_file(), "discovered_tools.yaml"
        )
        self.assert_user_file(
            config_porter._discovered_file(), "discovered_tools.yaml"
        )

    def test_overrides_and_rules_paths(self):
        self.assert_user_file(
            config_store._local_overrides_file(), "local_overrides.yaml"
        )
        self.assert_user_file(
            tool_path_overrides._overrides_file(), "local_overrides.yaml"
        )
        self.assert_user_file(
            market_sources._sources_file(), "market_sources.yaml"
        )
        self.assert_user_file(
            rules_shared.settings_path(), "shared_rules_settings.json"
        )
        self.assert_user_file(rules_shared.content_path(), "shared_rules.md")

    def test_market_caches_and_state_paths(self):
        self.assert_user_file(mcp_market._cache_path(), "mcp_market_index.json")
        self.assert_user_file(
            mcp_market._featured_cache_path(), "mcp_market_featured.json"
        )
        self.assert_user_file(dsh_market._cache_path(), "dsh_market_catalog.json")
        self.assert_user_file(
            skill_market._featured_cache_path(), "market_featured.json"
        )
        self.assert_user_file(
            skill_market._desc_cache_path(), "market_descriptions.json"
        )
        self.assert_user_file(skill_market._avatar_dir(), "market_avatars")
        self.assert_user_file(dsh_plugins._profile_backup_dir(), "dsh_profile_backups")
        self.assert_user_file(
            ignored_changes._resolve_ignored_path(), "ignored_changes.yaml"
        )
        self.assert_user_file(change_tracker._resolve_state_file(), "state.yaml")
        self.assertEqual(Path(webdav_sync._data_dir()).resolve(), self.user_data.resolve())

    def test_github_token_path(self):
        import scan

        self.assert_user_file(scan._github_token_path(), "github_token")


if __name__ == "__main__":
    unittest.main()
