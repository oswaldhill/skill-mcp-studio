"""DSH 插件市场（2026-12-02）。

## 数据源

`dsh-plugin-shop-catalog` 这个 npm 包**就是** DSH 插件目录：

| 文件 | 内容 |
|---|---|
| `v1/index.json` | 索引（count / 各分片 URL 与 SHA-256） |
| `v1/plugins.<sha>.json` | 33633 个插件的完整记录 |
| `v1/stars.<sha>.json` | `{owner/repo: star 数}` |

单条插件含 `catalog.summary`（「这插件干嘛的」）与 `catalog.category`（分类）。

## 本文件守什么

* **SHA-256 校验必须硬失败** —— 用被改过的目录展示「可信插件」比不展示更糟
* 排序依据是 star（目录里没有安装量字段）
* 缺描述时返回空串，**不编造占位文案**
* 安装计划必须标出「会覆盖本地 link 依赖」这类副作用
* 内置 bundle（`@deepseek-ai/dsh-*`）一律拒绝卸载
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from dsh_market import (CATEGORY_LABELS, _repo_key,  # noqa: E402
                        _summary, _verify_sha256, plan_install, plan_uninstall)


class RepoKeyTest(unittest.TestCase):
    def test_parses_common_forms(self):
        cases = {
            "https://github.com/owner/repo": "owner/repo",
            "https://github.com/owner/repo.git": "owner/repo",
            "git+https://github.com/owner/repo.git": "owner/repo",
            "git@github.com:owner/repo.git": "owner/repo",
        }
        for raw, want in cases.items():
            with self.subTest(raw=raw):
                self.assertEqual(_repo_key(raw), want)

    def test_rejects_non_github(self):
        for raw in ("", "https://gitlab.com/a/b", "not a url"):
            with self.subTest(raw=raw):
                self.assertEqual(_repo_key(raw), "")


class SummaryTest(unittest.TestCase):
    def test_reads_en_summary(self):
        plugin = {"catalog": {"summary": {"en": "Does things"}}}
        self.assertEqual(_summary(plugin), "Does things")

    def test_falls_back_to_other_language(self):
        """只有中文摘要时也要取到，不能因为缺 en 就返回空。"""
        plugin = {"catalog": {"summary": {"zh": "做事情"}}}
        self.assertEqual(_summary(plugin), "做事情")

    def test_missing_returns_empty_not_placeholder(self):
        """缺摘要返回空串 —— 不编「暂无描述」之类文案。"""
        for plugin in ({}, {"catalog": {}}, {"catalog": {"summary": {}}},
                       {"catalog": {"summary": None}}):
            with self.subTest(plugin=plugin):
                self.assertEqual(_summary(plugin), "")


class Sha256VerifyTest(unittest.TestCase):
    def test_accepts_matching_digest(self):
        blob = b"hello"
        digest = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        self.assertTrue(_verify_sha256(blob, digest))

    def test_rejects_tampered_payload(self):
        blob = b"hello"
        wrong = "0" * 64
        self.assertFalse(_verify_sha256(blob, wrong),
                         "内容被改过必须校验失败 —— 用被改的目录展示可信插件更糟")

    def test_empty_expected_is_permissive(self):
        """index 里没登记 SHA 时放行（不是所有镜像都提供）。"""
        self.assertTrue(_verify_sha256(b"x", ""))


class CategoryLabelsTest(unittest.TestCase):
    def test_covers_known_categories(self):
        for key in ("tool", "ui", "integration", "workflow", "provider", "theme"):
            with self.subTest(key=key):
                self.assertIn(key, CATEGORY_LABELS, f"{key} 缺中文标签")


class InstallPlanTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.src = (ROOT / "core" / "dsh_market.py").read_text(encoding="utf-8")

    def test_rejects_empty_name(self):
        plan = plan_install("desktop", "")
        self.assertFalse(plan["ok"])

    def test_rejects_missing_profile(self):
        """profile 不存在要返回可展示的结果，而不是抛异常。"""
        plan = plan_install("no-such-profile-xyz", "some-plugin")
        self.assertFalse(plan["ok"])
        self.assertIn("profile", plan["reason"])

    def test_rejects_path_traversal(self):
        for bad in ("../etc", "a/b", ".."):
            with self.subTest(bad=bad):
                plan = plan_install(bad, "x")
                self.assertFalse(plan["ok"])

    def test_install_warns_about_link_dependency(self):
        """覆盖本地 link 依赖是破坏性副作用，计划里必须显式标出。"""
        self.assertIn("link:", self.src)
        self.assertIn("安装会覆盖它", self.src)

    def test_refuses_to_uninstall_builtin_bundle(self):
        """DSH 内置 bundle 删了宿主起不来，必须拒绝。"""
        plan = plan_uninstall("desktop", "@deepseek-ai/dsh-base")
        self.assertFalse(plan["ok"])
        self.assertIn("内置", plan["reason"])

    def test_uninstall_rejects_unknown_plugin(self):
        plan = plan_uninstall("desktop", "no-such-plugin-xyz")
        self.assertFalse(plan["ok"])


class ApplySafetyTest(unittest.TestCase):
    """写操作的顺序约定：备份 → 原子写 → 重解析 → 失败回滚。"""

    @classmethod
    def setUpClass(cls):
        cls.src = (ROOT / "core" / "dsh_market.py").read_text(encoding="utf-8")

    def test_backup_before_write(self):
        start = self.src.index("def apply_plan(")
        body = self.src[start:]
        self.assertIn("backup_path", body, "改 package.json 前必须备份")
        self.assertIn("atomic_write", body, "必须原子写")

    def test_reparse_after_write(self):
        start = self.src.index("def apply_plan(")
        body = self.src[start:]
        self.assertIn("reparsed", body, "写完必须重新解析校验")

    def test_rollback_on_failure(self):
        start = self.src.index("def apply_plan(")
        body = self.src[start:]
        self.assertIn("rolled_back", body, "失败必须回滚并报告回滚结果")


class DshMarketCliTest(unittest.TestCase):
    def test_cli_flags_registered(self):
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        for flag in ('"--dsh-market"', '"--dsh-plugin-install"',
                     '"--dsh-plugin-uninstall"', '"--dsh-profile"'):
            with self.subTest(flag=flag):
                self.assertIn(flag, parser)

    def test_rust_allowlist_covers_them(self):
        """前端调用这些出口，Rust 白名单必须已登记，否则被安全边界拦截。"""
        rs = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
        for flag in ("--dsh-market", "--dsh-plugin-install",
                     "--dsh-plugin-uninstall", "--dsh-profile"):
            with self.subTest(flag=flag):
                self.assertIn(f'"{flag}"', rs)


class DshMarketGuiTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.src = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_market_panel_exists(self):
        self.assertIn('id="dsh-market-panel"', self.src)
        self.assertIn('data-action="open-dsh-market"', self.src)

    def test_install_requires_profile_selection(self):
        """没有 profile 就不能装 —— 装哪去必须明确。"""
        start = self.src.index("async function dshPluginInstall(")
        body = self.src[start:start + 1200]
        self.assertIn("没有可用的 DSH profile", body)

    def test_install_shows_plan_before_confirm(self):
        """安装前先取 dry-run 计划并展示，不能直接执行。"""
        start = self.src.index("async function dshPluginInstall(")
        body = self.src[start:start + 1200]
        self.assertIn("--dry-run", body, "应先取计划")

    def test_profile_list_reads_dsh_data(self):
        """profile 下拉必须读 `DSH_DATA`。

        踩过：第一版写 `SNAP.dsh`，那个键不存在，下拉恒为空。
        """
        start = self.src.index("function dshProfileOptions(")
        body = self.src[start:start + 900]
        code = "\n".join(ln for ln in body.splitlines()
                         if not ln.lstrip().startswith(("//", "*", "/*")))
        self.assertIn("DSH_DATA", code)
        # 只查代码行：注释里提到 `SNAP.dsh` 是在说明「不能用它」
        self.assertNotIn("SNAP.dsh", code)


if __name__ == "__main__":
    unittest.main()
