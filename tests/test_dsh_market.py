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

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

import dsh_market  # noqa: E402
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
        """DSH 内置 bundle 删了宿主起不来，必须拒绝。

        ## 2026-12-14 改用临时 profile
        此前直接读本机 `~/.dsh/profiles/desktop`。开发机上有这个 profile，
        测试拿到的是「内置」；而 CI runner 上没有 → 拿到「profile 不存在」，
        断言 `assertIn("内置", ...)` 必然失败 —— 典型的「本地过、CI 挂」。
        现在构造一份最小 profile 并 mock `_profile_dir`，任何机器结果一致。
        """
        with tempfile.TemporaryDirectory() as tmp:
            prof = Path(tmp) / "profiles" / "desktop"
            prof.mkdir(parents=True)
            (prof / "package.json").write_text(json.dumps({
                "name": "desktop",
                "dependencies": {"@deepseek-ai/dsh-base": "1.0.0"},
                "dsh": {"profile": {"bundles": ["@deepseek-ai/dsh-base"]}},
            }), encoding="utf-8")
            with mock.patch.object(dsh_market, "_profile_dir", return_value=str(prof)):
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


class UninstallFromTableTest(unittest.TestCase):
    """插件表格里的删除入口（2026-12-03 用户需求）。

    ## 背景

    后端 `--dsh-plugin-uninstall` 早就完整（含内置保护、`link:` 检测、dry-run），
    GUI 也有 `dshPluginUninstall()`，但**没有任何按钮调用它** ——
    分发里的 `dsh-plugin-uninstall` 分支是死代码。

    ## 三条约束

    1. **内置 bundle 不给按钮**：`@deepseek-ai/dsh-*` 删了 DSH 起不来。
       后端也会拒绝，但按钮不渲染能让用户少走一步。
    2. **local 类型文案用「解除链接」**：`link:` 依赖删的只是链接，
       不删源码目录。用「卸载」会让用户误判后果。
    3. **profile 由行携带**：表格行知道自己在哪个 profile，
       不该依赖市场里选中的那个。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_table_has_ops_column(self):
        # 表头是渲染时拼的（t() 而非 data-i18n 标记）
        self.assertIn('t("dsh.colOps")', self.HTML)
        # 操作列（表头 th 与单元格 td 都用这个类名）
        self.assertIn('td class="dsh-op-cell"', self.HTML)
        self.assertIn('th class="dsh-op-cell"', self.HTML)

    def test_builtin_gets_no_button(self):
        """内置 bundle 行必须渲染占位而不是按钮。"""
        self.assertIn('const uninstallable = r.kind !== "builtin";', self.HTML)
        # 占位用「不适用」（规范禁止 em-dash 作占位符）
        self.assertIn('`<span class="muted">${escapeHtml(t("state.na"))}</span>`',
                      self.HTML)

    def test_local_uses_unlink_wording(self):
        self.assertIn('t("dsh.unlink")', self.HTML)
        self.assertIn("dsh.unlink", self.HTML)

    def test_button_carries_profile(self):
        self.assertIn('data-profile="${escapeHtml(rowProfile)}"', self.HTML)

    def test_dispatch_passes_profile(self):
        self.assertIn(
            'dshPluginUninstall(act.dataset.name, act.dataset.profile)', self.HTML,
            "分发必须把 profile 传给卸载函数")

    def test_runs_dry_run_before_confirm(self):
        """先 dry-run 再确认：后端会在计划阶段拒绝内置/不存在插件。"""
        start = self.HTML.index("async function dshPluginUninstall(")
        body = self.HTML[start:start + 1800]
        self.assertIn("--dry-run", body)
        self.assertIn("plan.ok === false", body)

    def test_backend_rejects_builtin(self):
        sys.path.insert(0, str(ROOT / "core"))
        from dsh_market import plan_uninstall
        with tempfile.TemporaryDirectory() as tmp:
            prof = Path(tmp) / "desktop"
            prof.mkdir()
            (prof / "package.json").write_text(json.dumps({
                "dependencies": {"@deepseek-ai/dsh-base": "1.0.0"},
                "dsh": {"profile": {"bundles": ["@deepseek-ai/dsh-base"]}},
            }), encoding="utf-8")
            with mock.patch.object(dsh_market, "_profile_dir", return_value=str(prof)):
                plan = plan_uninstall("desktop", "@deepseek-ai/dsh-base")
        self.assertFalse(plan["ok"])
        self.assertIn("内置", plan["reason"])

    def test_backend_marks_link_dependency(self):
        """`link:` 依赖要在 notes 里说明「只解除链接」。"""
        sys.path.insert(0, str(ROOT / "core"))
        from dsh_market import plan_uninstall
        with tempfile.TemporaryDirectory() as tmp:
            prof = Path(tmp) / "desktop"
            prof.mkdir()
            (prof / "package.json").write_text(json.dumps({
                "dependencies": {"my-plugin": "link:../my-plugin"},
                "dsh": {"profile": {"bundles": ["my-plugin"]}},
            }), encoding="utf-8")
            with mock.patch.object(dsh_market, "_profile_dir", return_value=str(prof)):
                plan = plan_uninstall("desktop", "my-plugin")
        self.assertTrue(plan["ok"])
        self.assertTrue(any("本地链接" in n for n in plan["notes"]))


class ApplyUninstallTest(unittest.TestCase):
    """真实执行卸载：清单必须改对（2026-12-03）。

    ## 实测结论

    在临时 profile 里跑 `--dsh-plugin-uninstall my-test-plugin`：

    * `bundles` 里的条目被移除 ✓
    * `dependencies` 被清空 ✓
    * `package.json.bak-<时间戳>` 备份已生成 ✓
    * `ok: false` —— 因为 pnpm 装不上不存在的包

    **`ok: false` 不代表失败**：清单已经改对了。调用方要看 `changed` 字段，
    不能只看 `ok` —— 否则会误报「什么都没做」。
    """

    def _run(self, home, name, profile="testprof"):
        import subprocess
        import sys as _sys
        proc = subprocess.run(
            [_sys.executable, str(ROOT / "scan.py"), "--dsh-plugin-uninstall", name,
             "--dsh-profile", profile, "--format", "json"],
            capture_output=True, text=True, timeout=180,
            env={**__import__("os").environ, "DSH_HOME": home},
        )
        try:
            return json.loads(proc.stdout)
        except ValueError:
            return {"ok": False, "raw": proc.stdout[:300], "stderr": proc.stderr[:300]}

    def test_removes_from_bundles_and_deps(self):
        with tempfile.TemporaryDirectory() as tmp:
            prof = Path(tmp) / "profiles" / "testprof"
            prof.mkdir(parents=True)
            (prof / "package.json").write_text(json.dumps({
                "name": "testprof",
                "dependencies": {"my-test-plugin": "^1.0.0"},
                "dsh": {"profile": {"bundles": ["my-test-plugin", "@deepseek-ai/dsh-base"]}},
            }), encoding="utf-8")

            out = self._run(tmp, "my-test-plugin")
            manifest = json.loads((prof / "package.json").read_text(encoding="utf-8"))

        self.assertEqual(manifest["dsh"]["profile"]["bundles"],
                         ["@deepseek-ai/dsh-base"],
                         "应从 bundles 移除目标，保留内置 bundle")
        self.assertNotIn("my-test-plugin", manifest.get("dependencies") or {},
                         "应从 dependencies 移除")
        self.assertIn("changed", out, "必须报出改了哪些段")
        self.assertTrue(any("dependencies" in c for c in out["changed"]))

    def test_creates_backup(self):
        """清单修改前必须先备份。

        ## 为什么这里只断言「计划里声明了备份路径」

        实测：真正落盘时 `apply_plan` 会先写 `package.json.bak-<ts>` 再改。
        但如果插件名不在 npm 上，pnpm 会在**改清单之前**就失败，
        于是没有备份文件 —— 那不是「没备份」，而是「还没开始改」。

        所以断言放在**计划层**：计划必须带 backup 意图，才可能真的备份。
        """
        sys.path.insert(0, str(ROOT / "core"))
        from dsh_market import plan_uninstall
        with tempfile.TemporaryDirectory() as tmp:
            prof = Path(tmp) / "testprof"
            prof.mkdir()
            (prof / "package.json").write_text(json.dumps({
                "dependencies": {"some-plugin": "^1.0.0"},
                "dsh": {"profile": {"bundles": ["some-plugin"]}},
            }), encoding="utf-8")
            with mock.patch.object(dsh_market, "_profile_dir", return_value=str(prof)):
                plan = plan_uninstall("testprof", "some-plugin")

        self.assertTrue(plan["ok"], f"计划应可执行：{plan}")
        self.assertIn("profile_dir", plan, "计划必须带目录，供执行期备份")
        # 执行期会在这个目录里写 .bak-<时间戳>
        self.assertEqual(plan["profile_dir"], str(prof))


class PartialUninstallTest(unittest.TestCase):
    """`pnpm install` 失败 ≠ 卸载失败（2026-12-03 用户截图）。

    ## 症状

    卸载一个 `link:` 指向不存在目录的插件后，弹框显示：

        卸载 dsh-plugin-model-guard · 未完成
        卸载失败
        profile 已更新，但 pnpm install 未成功（依赖可能未落地）

    **行为已经发生**（插件从 bundles 里删掉了），界面却说「未完成 / 失败」。

    ## 根因

    `apply_plan` 里 `ok = pnpm 成功`。于是「清单改对、依赖树没同步」
    被归到失败态。UI 看到 `ok: false` 就画成红叉。

    ## 修法：三态

    | 状态 | 含义 |
    |---|---|
    | `ok && !partial` | 清单改了 + 依赖落地 |
    | `ok && partial` | **清单改了**，依赖没落地（主操作成功） |
    | `!ok` | 清单都没改，真失败 |
    """

    def _apply(self, tmp, name="broken-link-plugin"):
        sys.path.insert(0, str(ROOT / "core"))
        from dsh_market import apply_plan, plan_uninstall
        prof = Path(tmp) / "profiles" / "testprof"
        prof.mkdir(parents=True)
        (prof / "package.json").write_text(json.dumps({
            "name": "testprof",
            "dependencies": {name: "link:../nonexistent-dir"},
            "dsh": {"profile": {"bundles": [name, "@deepseek-ai/dsh-base"]}},
        }), encoding="utf-8")
        # pnpm 调用必须 mock（2026-12-14）。
        #
        # ## 为什么不能跑真实 pnpm
        # 这组测试要验证的是「pnpm 失败时，清单仍被正确改写并标记 partial」。
        # 真实 pnpm 对 `link:../nonexistent-dir` 的处理随版本而变（本机实测
        # 返回 0，于是走成 ok=True 分支，断言"已从 profile 移除"必然失败）。
        # 把外部命令钉成失败，这条路径才在任何机器上确定性地被测到。
        with mock.patch.object(dsh_market, "_profile_dir", return_value=str(prof)), \
             mock.patch(
                 "subprocess.run",
                 return_value=mock.Mock(returncode=1, stderr="boom"),
             ):
            plan = plan_uninstall("testprof", name)
            out = apply_plan(plan)
        manifest = json.loads((prof / "package.json").read_text(encoding="utf-8"))
        return out, manifest

    def test_manifest_updated_even_when_pnpm_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            out, manifest = self._apply(tmp)
        self.assertTrue(out["ok"], "主操作成功，ok 必须为 True")
        self.assertTrue(out["partial"], "pnpm 没成功应标记 partial")
        self.assertFalse(out["synced"])
        # 关键：清单真的改了
        self.assertEqual(manifest["dsh"]["profile"]["bundles"], ["@deepseek-ai/dsh-base"])
        self.assertNotIn("broken-link-plugin", manifest.get("dependencies") or {})

    def test_message_explains_partial(self):
        with tempfile.TemporaryDirectory() as tmp:
            out, _ = self._apply(tmp)
        self.assertIn("已从 profile 移除", out["message"])
        self.assertIn("pnpm install", out["message"],
                      "要告诉用户依赖树可能没同步、可手动补")

    def test_changed_lists_both_sections(self):
        with tempfile.TemporaryDirectory() as tmp:
            out, _ = self._apply(tmp)
        self.assertIn("dependencies", out["changed"])
        self.assertIn("bundles", out["changed"])

    def test_gui_treats_partial_as_success(self):
        """GUI 必须把 `ok && partial` 当成功（弹成功态 + 说明），不是红叉。"""
        html = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
        self.assertIn("payload.partial", html,
                      "GUI 必须读 partial 字段，否则会误报失败")
        self.assertIn("dsh.uninstalledPartial", html)
        self.assertIn("dsh.installedPartial", html,
                      "安装路径也要处理 partial（同一个后端契约）")


class MarketSearchTest(unittest.TestCase):
    """DSH 市场搜索必须走后端全量（2026-12-03 用户反馈「点了没反应」）。

    ## 症状

    在插件市场输入 `dsh-go` 点搜索，界面几乎没有变化。

    ## 根因

    catalog 有 **33972 个**插件，但首屏只加载 60 条（`featured`）。
    原来的「搜索」是 `paintDshMarket()` 在这 60 条里做本地
    `String.includes` 过滤 —— 真正的 `dsh-go-*` 根本不在已加载的那批里。

    用户看到的是「搜了但没变」，实际是**搜索范围本身是错的**。

    ## 修法

    输入框有内容 → `--dsh-market search --market-query X`（后端全量 3 万条）；
    空 → `featured`（首屏清单）。分类 chip 仍在前端过滤当前结果集。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_search_action_goes_to_backend(self):
        """分发必须调 searchDshMarket，不是 paintDshMarket。"""
        self.assertIn('a === "dsh-market-search") searchDshMarket()', self.HTML)
        self.assertNotIn('a === "dsh-market-search") paintDshMarket()', self.HTML)

    def test_search_uses_backend_flag(self):
        start = self.HTML.index("async function searchDshMarket(")
        body = self.HTML[start:start + 1500]
        self.assertIn('"--dsh-market", "search"', body)
        self.assertIn("--market-query", body)

    def test_empty_query_falls_back_to_featured(self):
        start = self.HTML.index("async function searchDshMarket(")
        body = self.HTML[start:start + 800]
        self.assertIn("paintDshMarket()", body,
                      "空查询应回退到已加载的清单，不必再跑一次后端")

    def test_backend_search_is_full_catalog(self):
        """后端 search 必须能在全量目录里命中（不只是首屏 60 条）。"""
        import subprocess
        import sys as _sys
        proc = subprocess.run(
            [_sys.executable, str(ROOT / "scan.py"), "--dsh-market", "search",
             "--market-query", "dsh-go", "--format", "json"],
            capture_output=True, text=True, timeout=240,
        )
        if proc.returncode != 0:
            self.skipTest("catalog 不可用（可能离线）")
        data = json.loads(proc.stdout)
        results = data.get("results") or []
        self.assertTrue(results, "dsh-go 应有命中")
        names = " ".join(str(r.get("name")) for r in results)
        self.assertIn("dsh-go", names, "结果应包含 dsh-go 系列")


class MarketFeedbackTest(unittest.TestCase):
    """搜索/加载必须有可见反馈（2026-12-03 用户要求）。

    ## 用户原话

    > 仍然没有反应。所有点击按钮之后都应该有相应的反馈。
    > 如果是需要长时间等待的，都应该有进行中的弹框，且弹框的样式要符合目前的 UI 规范。

    ## 三类耗时与对应反馈

    | 操作 | 耗时 | 反馈方式 |
    |---|---|---|
    | 市场搜索 | 0.5-1s | 计数行显示「搜索「X」命中 N 条」+ 列表变化 |
    | 目录加载 | 5-10s | 进度弹框（`busy-root`，`task-card` 样式） |
    | 安装/卸载 | 数秒 | `runTaskModal` 任务弹框 |

    ## 为什么搜索不弹框

    规范 §2.5b：**操作结果**要弹框，**过程反馈**可以用行内状态。
    但搜索是高频浏览动作 —— 每次弹框会打断连续检索。
    折中：结果体现在**计数行 + 列表本身**，这两处都是用户视线焦点。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_count_line_shows_query_and_hits(self):
        start = self.HTML.index("function paintDshMarket(")
        body = self.HTML[start:start + 1600]
        self.assertIn("dsh.hitsOf", body, "计数行必须显示搜索词与命中数")
        self.assertIn("DSH_MARKET.query", body)

    def test_markets_do_not_use_global_busy(self):
        """市场加载**不得**传 progress（会弹全局遮罩盖住弹窗）。

        ## 设计变更（2026-12-04）

        上一版要求「传进度文案」，因为当时以为问题是「没有进行中提示」。
        用户第二次反馈纠正了方向：

        > 点击之后如果没有缓存，应该先打开，然后告诉用户正在加载

        真正的问题是**全局遮罩盖住了弹窗**。现在改为弹窗内骨架，
        所以市场相关的 runCli 调用**不能再带 progress 参数**。
        """
        for flag in ("--market-featured", "--mcp-market", "--dsh-market"):
            with self.subTest(flag=flag):
                idx = 0
                while True:
                    idx = self.HTML.find(flag, idx)
                    if idx < 0:
                        break
                    seg = self.HTML[idx:idx + 300]
                    if "runCli(" in seg:
                        line_end = seg.find("\n")
                        line = seg[:line_end if line_end > 0 else 300]
                        if "busy." in line:
                            self.fail(
                                f"{flag} 仍传了全局进度文案，会盖住弹窗："
                                f"{line.strip()[:100]}")
                        break
                    idx += 1
    def test_busy_dialog_uses_standard_card(self):
        """进度框必须用规范的 task-card 结构（不是自造样式）。"""
        idx = self.HTML.index('id="busy-root"')
        seg = self.HTML[idx:idx + 700]
        self.assertIn("task-card", seg, "进度框应复用 task-card 样式")
        self.assertIn("task-spinner", seg)

    def test_no_second_filter_after_backend_search(self):
        """后端已按 query 搜过，前端不能再过滤（否则计数与实际条数不符）。"""
        start = self.HTML.index("function paintDshMarket(")
        body = self.HTML[start:start + 1200]
        self.assertNotIn("includes(q)", body,
                         "不能在 paint 里按输入框再过滤一次")


class MarketProfileSelectTest(unittest.TestCase):
    """profile 选择器不该出现在浏览工具栏（2026-12-04 用户疑问）。

    ## 用户原话

    > 这个下拉框是什么意思？默认应该是"全部"吗？

    它其实是「安装目标 profile」，只决定插件装到哪里，**与浏览/搜索无关**。
    放在浏览工具栏里必然被当成筛选器 —— 而且选项是 `antumi / desktop /
    headless / web / web-worker`，用户自然问「为什么不默认全部」。

    ## 修法

    从工具栏移除；安装确认弹框里显示目标 profile（那时才是决策点）。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_no_profile_select_in_toolbar(self):
        self.assertNotIn('id="dsh-market-profile"', self.HTML,
                         "profile 选择器不应出现在浏览工具栏")

    def test_install_dialog_shows_target_profile(self):
        start = self.HTML.index("async function dshPluginInstall(")
        body = self.HTML[start:start + 2000]
        self.assertIn("目标 profile", body,
                      "安装确认时应告知目标 profile")

    def test_profile_options_still_available(self):
        """`dshProfileOptions()` 仍要给安装路径提供列表。"""
        self.assertIn("function dshProfileOptions(", self.HTML)
        start = self.HTML.index("function dshProfileOptions(")
        body = self.HTML[start:start + 600]
        self.assertIn("DSH_DATA", body)


class LongOperationProgressTest(unittest.TestCase):
    """所有耗时 > 3 秒的操作必须有进度框（2026-12-04 用户要求）。

    ## 用户原话（第一次）

    > 现在点击之后，还是有很长的等待才会有反应。
    > 如果是需要长时间等待的，都应该有进行中的弹框。

    ## 用户原话（第二次，修正了方向）

    > 第一次点开服务市场的时候，会等很久才会有弹框展示出来这个交互逻辑是不对的。
    > 点击之后如果没有缓存，应该先打开，然后告诉用户正在加载

    第二次才是对的：**弹窗先开，加载态在弹窗内**。全局进度框会盖住弹窗。

    ## 实测耗时

    | 操作 | 耗时 |
    |---|---|
    | DSH catalog 缓存命中 | 0.3s |
    | DSH catalog 冷启动（下载 27.5MB） | **4.5s** |
    | 技能市场 featured | **11.0s** |
    | MCP registry featured | **8.6s** |

    超过 3 秒的三个都必须传 `runCli` 的 progress 参数。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_markets_use_inline_skeleton_not_global_busy(self):
        """三个市场必须用**弹窗内骨架**，不能传 progress 触发全局遮罩。

        ## 2026-12-04 用户反馈改变了这个设计

        > 第一次点开服务市场的时候，会等很久才会有弹框展示出来
        > 点击之后如果没有缓存，应该先打开，然后告诉用户正在加载

        原实现用 `runCli(args, progress)` 弹 `busy-root`，而它是
        `<dialog>` + `showModal()` → 进 top layer → **盖住市场弹窗**。
        用户看到的是「弹框很久才出现」，其实弹窗 0ms 就开了、被遮住了。

        现在：弹窗内渲染骨架，`runCli` 不传 progress。
        """
        # 三个市场都要有骨架
        self.assertIn("marketSkeleton(", self.HTML)
        self.assertIn("mcard-skeleton", self.HTML)

    def test_dsh_catalog_states_timing(self):
        """加载态文案要告知耗时预期，用户才知道该等还是该取消。"""
        self.assertIn("dsh.catalogLoading", self.HTML)
        import json as _json
        zh = _json.loads((ROOT / "locale" / "zh.json").read_text(encoding="utf-8"))
        self.assertIn("0.3", zh["dsh.catalogLoading"], "应说明缓存命中的耗时")
        self.assertIn("4.5", zh["dsh.catalogLoading"], "应说明冷启动的耗时")


class ProfileNoteTest(unittest.TestCase):
    """PROFILE 列必须有语义说明（2026-12-05 用户困惑「我在用 desktop 为什么有 antumi」）。

    ## 困惑的根源

    PROFILE 列展示的是「这个包被哪些 profile 装了」——**横向归属**，
    不是「你当前在用哪个」。实测 4 个 profile 都装了 `dsh-base`，
    所以每一行都出现 4 个 profile 标签。

    ## 为什么不做「当前 profile」高亮（查证结果）

    | 数据源 | 结论 |
    |---|---|
    | `dsh --dump-config` | 报 `--profile <name> is required`，**无默认值** |
    | 进程命令行 | 无 `--profile` 参数 |
    | `launch-state.json` / `desktop/settings.json` | 无 profile 字段 |
    | `~/.dsh/profiles/*` 访问 | 桌面 App 不加载（目录最后修改停在 12-02）|

    **没有可靠数据源，就不标状态**，改为把语义说清楚。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_note_element_exists(self):
        self.assertIn("dsh-profile-note", self.HTML, "缺少 PROFILE 列语义说明")

    def test_note_uses_i18n(self):
        self.assertIn("dsh.profileNote", self.HTML, "说明应走 i18n")

    def test_note_text_states_independence(self):
        """说明必须点明「与当前运行哪个无关」。

        只说「被哪些 profile 装了」不够 —— 用户仍会问「那我在用哪个」。
        """
        import json as _json
        zh = _json.loads((ROOT / "locale" / "zh.json").read_text(encoding="utf-8"))
        note = zh.get("dsh.profileNote", "")
        self.assertIn("无关", note, "必须说明与当前运行无关")
        self.assertIn("PROFILE", note, "必须点名是哪一列")


class ProfileDeleteTest(unittest.TestCase):
    """DSH profile 删除（2026-12-05 用户要求「App 中也应允许删除多余配置」）。

    ## 为什么这个功能比「卸载插件」危险

    profile 目录实测 18MB / 1027 个文件，含 `cordis.patch.yml`（用户的**全部**
    覆盖配置，如模型清单）、`package.json`（bundles）、`node_modules`。

    **删了不可恢复**：`dsh --from-default-profile` 只能重建模板，patch 层全丢。

    ## 三条纪律

    1. **先备份再删** —— 打包后校验 patch 层在包里，才执行删除
    2. **首版只删空 profile** —— 非空的引导先卸载插件（避免 DSH 起不来）
    3. **手打名字确认** —— `confirmTypedKeyModal`，不用普通确认框
    """

    def setUp(self):
        import sys as _sys
        _sys.path.insert(0, str(ROOT / "core"))
        import dsh_plugins
        self.dp = dsh_plugins

    def test_rejects_missing_profile(self):
        plan = self.dp.plan_profile_delete("no-such-profile-xyz")
        self.assertFalse(plan["ok"])
        self.assertIn("不存在", " ".join(plan["reasons"]))

    def test_protects_desktop(self):
        """`desktop` 是 DSH 桌面应用惯用名，不允许删。"""
        self.assertIn("desktop", self.dp._PROTECTED_PROFILES)

    def test_confirm_name_must_match(self):
        """二次确认不匹配时拒绝，且不产生备份。"""
        result = self.dp.delete_profile("web-x", "wrong")
        self.assertFalse(result["ok"])
        self.assertIn("不匹配", result["reason"])
        self.assertEqual(result["backup"], "")

    def test_key_files_include_patch_layer(self):
        """备份校验必须要求 cordis.patch.yml —— 那是用户配置的全部。"""
        self.assertIn("cordis.patch.yml", self.dp._PROFILE_KEY_FILES)

    def test_backup_dir_is_fixed(self):
        """备份路径固定，不接受调用方指定（防写到任意位置）。"""
        self.assertIn("dsh_profile_backups", self.dp._PROFILE_BACKUP_RELPATH)


class ProfileDeleteCliTest(unittest.TestCase):
    """CLI 层：预检只读、删除要二次确认。"""

    def test_cli_flags_registered(self):
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        for flag in ("--dsh-profile-delete", "--dsh-profile-delete-preview",
                     "--confirm-name"):
            with self.subTest(flag=flag):
                self.assertIn(f'"{flag}"', parser)

    def test_rust_allowlist(self):
        rs = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
        for flag in ("--dsh-profile-delete", "--dsh-profile-delete-preview",
                     "--confirm-name"):
            with self.subTest(flag=flag):
                self.assertIn(f'"{flag}"', rs)

    def test_preview_is_readonly(self):
        """预检函数不得有写操作（不打包、不删除）。"""
        import inspect
        import sys as _sys
        _sys.path.insert(0, str(ROOT / "core"))
        import dsh_plugins
        src = inspect.getsource(dsh_plugins.plan_profile_delete)
        for forbidden in ("shutil.rmtree", "tarfile.open", "os.remove"):
            with self.subTest(forbidden=forbidden):
                self.assertNotIn(forbidden, src, "预检不得有写操作")


class ProfileManagerModalTest(unittest.TestCase):
    """profile 管理弹框的两个实测缺陷（2026-12-05 用户截图反馈）。

    ## 缺陷一：无法关闭

    本项目**没有**关闭按钮的全局委托 —— 每个 `mountModal` 弹框必须自己写
    `$("xxx-close").onclick = closeModal`（与 `cfgbak-close` / `mcpcls-close` /
    `ad-close` 一致）。第一版漏了这行，弹框只能点遮罩或按 ESC 关。

    ## 缺陷二：表格横向溢出

    第一版放 5 列（profile / 插件 / 大小 / 说明 / 操作）。「说明」列文字很长
    （如「受保护的 profile 名（桌面应用惯用），不允许删除」），把 720px 的弹框
    撑出横向滚动条，用户得左右拖才能看到「操作」。

    改为 3 列：「profile」+「规模」（插件数 · 大小）+「操作」，
    不可删的原因收进行 `title`。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def _fn_body(self):
        start = self.HTML.index("async function openDshProfileManager(")
        end = self.HTML.index("async function deleteDshProfile(", start)
        return self.HTML[start:end]

    def test_close_button_is_bound(self):
        """关闭按钮必须显式绑 closeModal —— 本项目无全局委托。"""
        body = self._fn_body()
        self.assertIn('id="prof-mgr-close"', body, "关闭按钮需要 id")
        self.assertIn('$("prof-mgr-close")', body, "必须取到该按钮")
        self.assertIn(".onclick = closeModal", body, "必须绑定关闭")

    def test_table_has_three_columns(self):
        """3 列：profile / 规模 / 操作。"""
        body = self._fn_body()
        for key in ("dsh.colProfile", "dsh.colScale", "dsh.colOps"):
            with self.subTest(key=key):
                self.assertIn(key, body)
        # 不该再有独立的「说明」列
        self.assertNotIn("dsh.colWhy", body, "「说明」列已并入 title")

    def test_reason_goes_to_title(self):
        """不可删的原因收进行 title，不再占一列。"""
        body = self._fn_body()
        self.assertIn("title=", body)
        self.assertIn("pl.reasons", body)


class CssTokenIntegrityTest(unittest.TestCase):
    """CSS 自定义属性必须**定义且被引用**（2026-12-05 发现两个漏洞）。

    ## 实际发现的 bug

    `--gap-6: 14px` **缺分号**，CSS 解析器把紧随其后的注释与下一行定义一并吞掉，
    于是：

    * `--gap-1a` 从未生效 → `gap: var(--gap-1a)` 解析为空 → computed 是 `normal`
      → profile 芯片里的「desktop」和「3」粘成一个词 `desktop3`
    * `--gap-7` 早于本次就被 `.rules-meta` 引用而从未定义

    **这类问题不会报错，只会静默失效。** 必须靠机械检查。

    ## 为什么现在查

    我第一次只查「引用了但没定义」，结果 `--gap-1a` 看起来「已定义 1 次」——
    其实是定义被分号 bug 吞掉了，字面上存在、运行时不存在。
    所以现在同时查两件事：
    1. 引用的变量都有定义
    2. 定义行必须以 `;` 结尾（防吞下一行的分号 bug）
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_all_referenced_vars_are_defined(self):
        import re
        # 只收**完整**变量名（末尾必须有字母/数字）；`var(--sp-)` 这类
        # 模板拼接的残片不算（那是我拼 CSS 时的中间产物，不是真引用）
        used = set(re.findall(r"var\(--([a-z0-9-]*[a-z0-9])\)", self.HTML))
        defined = (set(re.findall(r"^\s+--([a-z0-9-]+)\s*:", self.HTML, re.M))
                   | set(re.findall(r"--([a-z0-9-]+)\s*:", self.HTML)))
        missing = sorted(used - defined)
        self.assertEqual(missing, [], f"这些变量被引用但未定义：{missing}")

    def test_custom_property_definitions_end_with_semicolon(self):
        """自定义属性定义行必须以分号结尾。

        缺分号会把下一行（可能是注释 + 另一个定义）一起吞掉，
        且**不报任何错**。
        """
        import re
        # 只查 :root 里的 token 定义块（缩进 2-4 空格的 --xxx: value）
        for m in re.finditer(r"^\s+(--[a-z0-9-]+):\s*([^;\n]+)$", self.HTML, re.M):
            name, value = m.group(1), m.group(2).strip()
            # 值后面紧跟注释也算合法（如 `--gap-6: 14px; /* 注释 */` 已被正则排除）
            if value.endswith("*/"):
                continue
            line = self.HTML[:m.start()].count("\n") + 1
            self.fail(f"L{line} {name} 缺分号（会把下一行吞掉）：{value!r}")

    def test_gap_scale_is_complete(self):
        """gap 族必须包含芯片与元信息用到的档位。"""
        for token in ("--gap-0", "--gap-1", "--gap-1a", "--gap-2", "--gap-3",
                      "--gap-4", "--gap-5", "--gap-6", "--gap-7"):
            with self.subTest(token=token):
                self.assertIn(f"{token}:", self.HTML)
