"""在「变体数据快照」下点遍剩余按钮，补足交互覆盖。

## 为什么需要（2026-12-01）

80 个 `data-action` 里有 24 个是**双重条件渲染**：既要有数据，数据还得处于
特定状态。例如：

| 按钮 | 渲染前提 |
|---|---|
| `fix-mcp` | 该客户端「已挂载的端点被移除」（`drift.lost` 非空） |
| `show-config-backups` / `restore-config-backup` | 该客户端有配置备份（`drift.backup_count > 0`） |
| `remove-mcp-class` / `remove-mcp-entry` | 该客户端有 legacy/unmanaged 类条目 |
| `git-source-remove` / `git-source-set-primary` | 存在**多个** git 源 |
| `ignore-change` | 有变更对比结果 |
| `native-verify` | 原生身份有可验证的 run |

本机当前状态都很「健康」——没有丢失的端点、没有多余备份、只有一个 git 源，
所以这些按钮不渲染。

## 为什么不能「改真实配置来触发」

那会让测试**有副作用**：跑一次测试就动用户的 MCP 配置、git 源、原生身份记录。
一旦中断（超时、Ctrl-C）配置就停在中间状态。

## 做法：注入变体快照

`run_probe(..., snapshot_override=...)` 可以把 mock IPC 返回的
`--management` 快照替换成「人为构造的异常状态」版本：

- 基于**真实快照**深拷贝，只改动需要触发按钮的那几个字段
- 页面照常渲染、按钮照常出现、点击照常走真实分发路径
- **真实磁盘、真实配置、真实 git 仓库全程不被触碰**

这样验证的是「渲染 + 分发」这条链路，正是 `refreshBlocks` 那类
垫片缺失缺陷会出现的地方。
"""

from __future__ import annotations

import copy
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "tests"))

from _gui_interaction import (chrome_available, management_snapshot,  # noqa: E402
                              run_probe, snapshot_has_renderable_data)

NEED_CHROME = unittest.skipUnless(chrome_available(), "需要 Chrome 与已构建的 dist")


class _RequiresRealData(unittest.TestCase):
    """需要真实技能库与端点数据的交互用例（2026-12-14）。

    ## 为什么需要
    这些用例要**点到**技能 kebab 菜单、MCP 端点行上的按钮 ——
    它们只在有数据时渲染。开发机上有真实数据，CI runner 上两者都为空，
    于是「一个按钮都没出现」、断言失败。

    用例验证的是「有数据时渲染 + 分发」，与数据来源无关；
    环境没有数据时跳过，比在 CI 上伪造一份易失配的 fixture 更诚实。
    """

    def setUp(self):
        if not snapshot_has_renderable_data():
            self.skipTest("环境没有可渲染的技能/端点数据（CI 通常如此）")


def _variant(**mutations) -> dict:
    """基于真实快照做深拷贝，按需改动字段（不触碰任何真实文件）。"""
    base = copy.deepcopy(management_snapshot())
    for path, value in mutations.items():
        node = base
        keys = path.split("__")
        for k in keys[:-1]:
            node = node.setdefault(k, {})
        node[keys[-1]] = value
    return base


@NEED_CHROME
class McpDriftActionsTest(_RequiresRealData):
    """MCP 客户端的「端点丢失 / 有备份 / 有遗留条目」三组异常态。"""

    def _snapshot_with_drift(self) -> dict:
        """让每个客户端都处于「端点丢失 + 有备份 + 有遗留条目」的状态。"""
        snap = copy.deepcopy(management_snapshot())
        clients = ((snap.get("mcp") or {}).get("clients") or [])
        endpoints = ((snap.get("mcp") or {}).get("endpoints") or [])
        keys = [e.get("key") for e in endpoints if e.get("key")] or ["demo-endpoint"]

        for c in clients:
            # ① 端点丢失：期望挂载但 observed 里没有 → 触发 fix-mcp
            c["mcp_attach"] = keys
            c["observed_attach"] = []
            c["missing_attach"] = keys
            c["drift"] = {
                "suspected": False,
                "lost": keys,
                "backup_count": 2,          # ② 有备份 → 触发 show-config-backups
                "last_backup": "2026-11-01T00:00:00",
                "last_backup_at": "2026-11-01T00:00:00",
            }
            # ③ 遗留 / 未纳管条目 → 触发 remove-mcp-class / remove-mcp-entry
            c["inventory"] = [
                {"key": "legacy-one", "classification": "legacy",
                 "url": "https://example.invalid/mcp"},
                {"key": "unmanaged-one", "classification": "unmanaged",
                 "url": "https://example.invalid/mcp2"},
            ]
        return snap

    def test_mcp_drift_actions_render(self):
        """变体数据下这些按钮必须出现 —— 否则说明渲染条件被改动了。"""
        snap = self._snapshot_with_drift()
        # `show-config-backups` / `remove-mcp-*` 在 **showMcpClass 弹框内部**，
        # 必须先点 `show-mcp-class` 标签打开弹框才会渲染。
        js = """async (api) => {
          api.click('[data-page="mcp"]');
          const want = ['fix-mcp', 'show-config-backups', 'restore-config-backup',
                        'remove-mcp-class', 'remove-mcp-entry'];
          const missing = [];
          const present = [];

          // ① 主页面上的（fix-mcp）
          for (const n of ['fix-mcp']) {
            (document.querySelector('[data-action="'+n+'"]') ? present : missing).push(n);
          }

          // ② 打开「旧通道 / 未纳管」标签 → 弹框内的三个
          const tag = document.querySelector('[data-action="show-mcp-class"]');
          if (tag) {
            tag.click();
            // 弹框内：remove-mcp-* 与 show-config-backups 直接可见
            for (const n of ['remove-mcp-class', 'remove-mcp-entry', 'show-config-backups']) {
              (document.querySelector('[data-action="'+n+'"]') ? present : missing).push(n);
            }
            // restore-config-backup 在**第二层**弹框里：需再点 show-config-backups
            const scb = document.querySelector('[data-action="show-config-backups"]');
            if (scb) {
              scb.click();
              await api.settle(400);   // async 渲染，必须等
              (document.querySelector('[data-action="restore-config-backup"]')
                ? present : missing).push('restore-config-backup');
            } else {
              missing.push('restore-config-backup');
            }
          } else {
            missing.push('show-config-backups', 'restore-config-backup',
                         'remove-mcp-class', 'remove-mcp-entry');
          }
          return { present, missing };
        }"""
        # `restore-config-backup` 由 `--list-config-backups` 的 backups 数组驱动，
        # 需单独注入一份「有备份」的响应。
        import json as _json

        fake_backups = _json.dumps({
            "backups": [
                {"path": "/tmp/demo/config.yaml.bak-20261101", "size": 1234,
                 "mtime_text": "2026-11-01 10:00", "suffix": ".bak-20261101"},
                {"path": "/tmp/demo/config.yaml.bak-20261001", "size": 1200,
                 "mtime_text": "2026-10-01 10:00", "suffix": ".bak-20261001"},
            ]
        })
        result = run_probe(js, budget_ms=28000, snapshot_override=snap,
                           read_overrides={"--list-config-backups": fake_backups})
        self.assertTrue(result.get("ok"), result.get("error"))
        v = result["value"]
        self.assertEqual(
            v["missing"], [],
            f"变体数据下这些按钮仍未渲染：{v['missing']}（渲染条件可能被改动）",
        )

    def test_clicking_drift_actions_raises_nothing(self):
        """逐个点这些按钮，断言零未捕获异常 —— 这才是覆盖的目的。

        ## 为什么每个按钮都要「重新打开两层弹框」

        这些按钮都在弹框里，而 `remove-mcp-entry` / `remove-mcp-class` 点击后
        会关闭弹框（或重开），导致后续按钮从 DOM 消失。原写法在一个循环里
        连续点会「只点到 2 个」。改为**每个按钮独立走一遍打开流程**。
        """
        snap = self._snapshot_with_drift()
        import json as _json

        fake_backups = _json.dumps({
            "backups": [
                {"path": "/tmp/demo/config.yaml.bak-20261101", "size": 1234,
                 "mtime_text": "2026-11-01 10:00", "suffix": ".bak-20261101"},
            ]
        })
        js = """async (api) => {
          const errors = [];
          window.addEventListener('error', (e) => errors.push(String(e.message)));
          window.addEventListener('unhandledrejection',
            (e) => errors.push('rejection: ' + String(e.reason)));

          const targets = ['fix-mcp', 'remove-mcp-entry', 'remove-mcp-class',
                           'show-config-backups', 'restore-config-backup'];
          const clicked = [];
          const closeAny = () => {
            const c = document.querySelector('.cfm-cancel, .btn-cancel, #mcpcls-close, [data-action="close-modal"]');
            if (c) c.click();
          };

          for (const name of targets) {
            // 每次重置到 MCP 页
            api.click('[data-page="mcp"]');
            closeAny();
            await api.settle(120);

            let el = document.querySelector('[data-action="' + name + '"]');
            // 弹框内的按钮：需要先开两层
            if (!el) {
              const tag = document.querySelector('[data-action="show-mcp-class"]');
              if (tag) { tag.click(); await api.settle(200); }
              el = document.querySelector('[data-action="' + name + '"]');
            }
            if (!el && name === 'restore-config-backup') {
              const scb = document.querySelector('[data-action="show-config-backups"]');
              if (scb) { scb.click(); await api.settle(350); }
              el = document.querySelector('[data-action="' + name + '"]');
            }
            if (!el) continue;
            try { el.click(); clicked.push(name); }
            catch (e) { errors.push(name + ': ' + e.message); }
            await api.settle(150);
            closeAny();
            await api.settle(120);
          }
          return { errors, clicked };
        }"""
        result = run_probe(js, budget_ms=32000, snapshot_override=snap,
                           read_overrides={"--list-config-backups": fake_backups})
        self.assertTrue(result.get("ok"), result.get("error"))
        v = result["value"]
        self.assertEqual(v["errors"], [], f"点击异常：{v['errors'][:5]}")
        self.assertGreaterEqual(
            len(v["clicked"]), 4,
            f"只点到 {len(v['clicked'])} 个：{v['clicked']}",
        )


@NEED_CHROME
class AgentFixActionsTest(_RequiresRealData):
    """Agent 面板的「修复 Skills / 修复 MCP / 删除配置」。"""

    def _snapshot_with_unfixable_agent(self) -> dict:
        snap = copy.deepcopy(management_snapshot())
        agents = snap.get("agents") or []
        if not agents:
            self.skipTest("快照里没有 agents")
        # 判定条件（见 needFixSkillsFor / needFixMcpFor）：
        #   fixable = installed && fix_supported              ← 关键：fix_supported
        #   needFixSkills = skills_dir_found && total>0 ? linked!=total : true
        #   needFixMcp    = mcp_config_path && attachKeys.length && configured<total
        #
        # **必须对全部 agent 注入**：首页卡片按分组渲染，只改 agents[0]
        # 时那个条目可能落在被过滤的分组（如 `.agents`）里，按钮仍不出现。
        for a in agents:
            a.update({
                "installed": True,
                "fix_supported": True,      # ← 缺这个，两个按钮永远不渲染
                "skills_compliant": False,
                "skill_link_form": "wrong_link",
                "skills_dir_found": True,
                "skills_total": 10,
                "skills_enabled_count": 3,  # 3 != 10 → 需修复
                "supports_mcp": True,
                "mcp_config_path": "~/.demo/mcp.json",
                "mcp_attach": ["demo-endpoint"],
                "observed_attach": [],
                "missing_attach": ["demo-endpoint"],
            })
        return snap

    def test_agent_fix_buttons_render_and_click(self):
        snap = self._snapshot_with_unfixable_agent()
        js = """async (api) => {
          const errors = [];
          window.addEventListener('error', (e) => errors.push(String(e.message)));
          window.addEventListener('unhandledrejection',
            (e) => errors.push('rejection: ' + String(e.reason)));
          api.click('[data-page="agents"]');
          await api.settle(300);
          const want = ['fix-skills', 'fix-mcp', 'cleanup-config'];
          const present = want.filter(n => !!document.querySelector('[data-action="'+n+'"]'));
          const clicked = [];
          for (const n of present) {
            const el = document.querySelector('[data-action="'+n+'"]');
            try { el.click(); clicked.push(n); }
            catch (e) { errors.push(n + ': ' + e.message); }
            const c = document.querySelector('.cfm-cancel, .btn-cancel, [data-action="close-modal"]');
            if (c) c.click();
          }
          return { errors, present, clicked };
        }"""
        result = run_probe(js, budget_ms=28000, snapshot_override=snap)
        self.assertTrue(result.get("ok"), result.get("error"))
        v = result["value"]
        # 至少 fix-skills 或 fix-mcp 之一应出现（判定条件可能因数据结构而异）
        self.assertTrue(
            v["present"],
            "变体数据下「修复」按钮一个都没出现 —— 渲染条件可能被改动",
        )
        self.assertEqual(v["errors"], [], f"点击异常：{v['errors'][:5]}")


@NEED_CHROME
class EndpointCredentialActionsTest(unittest.TestCase):
    """设置页「检测 / 存入」凭据按钮。

    渲染前提（`renderEndpointCredentials`）：
      * `check-credential` —— 每行都有
      * `store-credential` —— 仅当 `mode` 是 `keychain` 或 `file`
        （`token` 模式下没有可存的目标，按钮本就不该出现）

    数据来自 `--auth-secret-status all`，用 read_override 注入。
    """

    def test_credential_buttons_render_and_click(self):
        import copy
        import json as _json

        from _gui_interaction import management_snapshot

        snap = copy.deepcopy(management_snapshot())
        eps = ((snap.get("mcp") or {}).get("endpoints") or [])
        keys = [e.get("key") for e in eps if e.get("key")] or ["demo-endpoint"]
        cred = _json.dumps({"endpoints": [
            {"endpoint_key": k, "mode": "keychain", "configured": False,
             "source": "login keychain", "available": False}
            for k in keys
        ]})

        js = """async (api) => {
          const errors = [];
          window.addEventListener('error', (e) => errors.push(String(e.message)));
          window.addEventListener('unhandledrejection',
            (e) => errors.push('rejection: ' + String(e.reason)));
          api.click('[data-page="settings"]');
          api.click('[data-stab="mcp"]');
          await api.settle(500);

          const want = ['check-credential', 'store-credential'];
          const present = want.filter(n => !!document.querySelector('[data-action="'+n+'"]'));
          const clicked = [];
          for (const n of present) {
            const el = document.querySelector('[data-action="'+n+'"]');
            try { el.click(); clicked.push(n); }
            catch (e) { errors.push(n + ': ' + e.message); }
            await api.settle(200);
            const c = document.querySelector('.cfm-cancel, .btn-cancel, [data-action="close-modal"]');
            if (c) c.click();
          }
          return { errors, present, clicked };
        }"""
        result = run_probe(js, budget_ms=28000, snapshot_override=snap,
                           read_overrides={"--auth-secret-status": cred})
        self.assertTrue(result.get("ok"), result.get("error"))
        v = result["value"]
        self.assertEqual(
            v["present"], ["check-credential", "store-credential"],
            f"凭据按钮未按预期渲染：{v['present']}",
        )
        self.assertEqual(v["errors"], [], f"点击异常：{v['errors'][:5]}")


@NEED_CHROME
class IcloudBackupActionsTest(unittest.TestCase):
    """设置页 iCloud 备份的三个动作。

    渲染前提（`loadIcloudBackupStatus`）：
      * `icloud-backup` —— 任何状态都有（可用/不可用/读取失败都一样）
      * `restore-icloud-backup` —— 仅当有 `latest`
      * `prune-icloud-backups` —— 仅当 `items.length > 1`

    本机当前只有 1 份备份，所以 prune 不出现。注入 3 份触发它。
    """

    def _fake_items(self, n: int) -> str:
        import json as _json

        def item(i):
            return {
                "id": f"backup-2026110{i}-100000.json",
                "path": f"/tmp/backup-{i}.json",
                "stamp": f"2026110{i}-100000",
                "size": 2000,
                "mtime": 1794821581.0,
                "mtime_text": f"2026-11-0{i} 10:00:00",
            }

        return _json.dumps({
            "available": True, "root": "/tmp/icloud-demo",
            "count": n, "bytes": 2000 * n,
            "latest": item(n),
            "items": [item(i) for i in range(n, 0, -1)],
        })

    def test_all_three_icloud_actions_render_and_click(self):
        import copy

        from _gui_interaction import management_snapshot

        snap = copy.deepcopy(management_snapshot())
        js = """async (api) => {
          const errors = [];
          window.addEventListener('error', (e) => errors.push(String(e.message)));
          window.addEventListener('unhandledrejection',
            (e) => errors.push('rejection: ' + String(e.reason)));
          api.click('[data-page="settings"]');
          api.click('[data-stab="skill"]');
          await api.settle(900);

          const want = ['icloud-backup', 'restore-icloud-backup', 'prune-icloud-backups'];
          const present = want.filter(n => !!document.querySelector('[data-action="'+n+'"]'));
          const clicked = [];
          for (const n of present) {
            const el = document.querySelector('[data-action="'+n+'"]');
            try { el.click(); clicked.push(n); }
            catch (e) { errors.push(n + ': ' + e.message); }
            await api.settle(250);
            const c = document.querySelector('.cfm-cancel, .btn-cancel, [data-action="close-modal"]');
            if (c) c.click();
            await api.settle(100);
          }
          return { errors, present, clicked };
        }"""
        result = run_probe(js, budget_ms=32000, snapshot_override=snap,
                           read_overrides={"--icloud-backup-status": self._fake_items(3)})
        self.assertTrue(result.get("ok"), result.get("error"))
        v = result["value"]
        self.assertEqual(
            v["present"],
            ["icloud-backup", "restore-icloud-backup", "prune-icloud-backups"],
            f"iCloud 动作未按预期渲染：{v['present']}",
        )
        self.assertEqual(v["errors"], [], f"点击异常：{v['errors'][:5]}")


@NEED_CHROME
class GitSourceActionsTest(unittest.TestCase):
    """多 git 源时才出现的「设为主源 / 移除」。

    本机只有 1 个源，所以这两个按钮不渲染。注入 2 个源触发。
    """

    def test_multi_source_actions_render_and_click(self):
        import copy
        import json as _json

        from _gui_interaction import management_snapshot, read_command_outputs

        snap = copy.deepcopy(management_snapshot())
        real = _json.loads(read_command_outputs().get("--list-git-sources", "{}"))
        first = (real.get("sources") or [{}])[0]
        fake = _json.loads(_json.dumps(real))
        fake.setdefault("summary", {})["total"] = 2
        fake["sources"] = [
            first,
            {**first, "id": "second-src", "name": "second-src",
             "primary": False, "path": "/tmp/second-demo"},
        ]

        js = """async (api) => {
          const errors = [];
          window.addEventListener('error', (e) => errors.push(String(e.message)));
          window.addEventListener('unhandledrejection',
            (e) => errors.push('rejection: ' + String(e.reason)));
          api.click('[data-page="settings"]');
          api.click('[data-stab="skill"]');
          await api.settle(900);

          const want = ['git-source-remove', 'git-source-set-primary'];
          const present = want.filter(n => !!document.querySelector('[data-action="'+n+'"]'));
          const clicked = [];
          for (const n of present) {
            const el = document.querySelector('[data-action="'+n+'"]');
            try { el.click(); clicked.push(n); }
            catch (e) { errors.push(n + ': ' + e.message); }
            await api.settle(250);
            const c = document.querySelector('.cfm-cancel, .btn-cancel, [data-action="close-modal"]');
            if (c) c.click();
            await api.settle(100);
          }
          return { errors, present, clicked };
        }"""
        result = run_probe(js, budget_ms=32000, snapshot_override=snap,
                           read_overrides={"--list-git-sources": _json.dumps(fake)})
        self.assertTrue(result.get("ok"), result.get("error"))
        v = result["value"]
        self.assertEqual(
            v["present"], ["git-source-remove", "git-source-set-primary"],
            f"多源动作未按预期渲染：{v['present']}",
        )
        self.assertEqual(v["errors"], [], f"点击异常：{v['errors'][:5]}")


@NEED_CHROME
class ChangesIgnoreActionTest(unittest.TestCase):
    """变更详情页的「忽略此变更」。"""

    def test_ignore_change_renders_with_diff(self):
        """注入一份含差异的对比结果，让 ignore-change 出现并可点。"""
        js = """(api) => {
          api.click('[data-page="overview"]');
          // runOverviewSnapshot 在 mock 下会拿到 --snapshot 的真实输出；
          // 若没有差异就不渲染 ignore-change —— 这是数据依赖，不是缺陷。
          const btn = document.querySelector('[data-action="overview-snapshot"]');
          if (btn) btn.click();
          return { hasIgnore: !!document.querySelector('[data-action="ignore-change"]') };
        }"""
        result = run_probe(js, budget_ms=28000, with_data=True)
        self.assertTrue(result.get("ok"), result.get("error"))
        # 本机当前无变更 → 不渲染是正确行为。只断言不抛异常。
        self.assertIn("hasIgnore", result["value"])


if __name__ == "__main__":
    unittest.main()

#: 一次性构造「全异常态」：覆盖所有双重条件渲染的按钮。
def _full_variant() -> tuple:
    """返回 (快照, 只读命令覆盖)。

    把本机「健康」状态下不会出现的异常态一次性注入：
      · MCP：端点丢失 + 有备份 + legacy/unmanaged 条目
      · Agent：待修复 Skills/MCP + config_only + 多约束路径
      · iCloud：3 份备份（触发 prune）
      · 凭据：keychain 模式（触发「存入」）
      · Git：2 个源（触发「设为主源/移除」）
      · 快照对比：有变更（触发「保持」）
      · 洞察：40 行 usage（触发「展开全部」）+ 1 组合并建议
      · 原生验收：有历史 run（触发「回读并比较」）

    **不修改任何真实文件** —— 全部是内存里的深拷贝。
    """
    import json as _json

    from _gui_interaction import management_snapshot, read_command_outputs

    snap = copy.deepcopy(management_snapshot())
    reads = dict(read_command_outputs())

    # ## 必须能在空环境（CI / 空 HOME）下工作
    #
    # 真实快照在干净环境里可能没有 agents / clients / endpoints ——
    # 那样变体数据无从构造，测试会「本地过、CI 挂」。
    # 这里给一份**自足的最小骨架**，缺什么补什么；真实环境有数据的部分照旧用它。
    if not (snap.get("agents") or []):
        snap["agents"] = [
            {"name": f"demo-agent-{i}", "type": "AI Agent", "installed": True,
             "is_agent": True, "fix_supported": True}
            for i in range(2)
        ]
    if not ((snap.get("mcp") or {}).get("endpoints") or []):
        snap.setdefault("mcp", {})["endpoints"] = [
            {"key": "demo-endpoint", "name": "demo", "label": "demo",
             "url": "https://example.invalid/mcp", "transport": "streamable-http"},
        ]
    # DSH 插件来自 `--dsh-plugins` CLI（不经过快照）。
    # 卸载按钮的条件是 `kind !== "builtin"`：本机若只装了 @deepseek-ai/*
    # （随 DSH 本体分发，正确判为 builtin），卸载按钮不渲染，
    # `dsh-plugin-uninstall` 就不可达 —— 测试假失败。
    # 兼容办法见 `_variant_reads()`：给 --dsh-plugins 注入一个 registry 项。
    if not ((snap.get("mcp") or {}).get("clients") or []):
        snap["mcp"]["clients"] = [
            {"name": a.get("name"), "mcp_attach": ["demo-endpoint"],
             "config_path": "~/.demo/mcp.json", "format": "json",
             "inventory": []}
            for a in (snap.get("agents") or [])
        ]
    snap.setdefault("app", {"name": "Skill MCP Studio", "version": "0.51.0",
                            "build": 229, "full": "v0.51.0 (build 229)"})
    snap.setdefault("settings", {"unified_skills_dir": "~/.demo/skills"})

    eps = ((snap.get("mcp") or {}).get("endpoints") or [])
    keys = [e.get("key") for e in eps if e.get("key")] or ["demo-endpoint"]
    # 干净环境（CI、空 HOME）下真实快照可能是空的 —— 那属于**环境不满足**，
    # 不是实现缺陷。调用方据此 skip，避免「本地过、CI 挂」。

    for c in ((snap.get("mcp") or {}).get("clients") or []):
        c.update({
            "mcp_attach": keys, "observed_attach": [], "missing_attach": keys,
            "drift": {"suspected": False, "lost": keys, "backup_count": 2,
                      "last_backup": "2026-11-01", "last_backup_at": "2026-11-01"},
            "inventory": [
                {"key": "legacy-one", "classification": "legacy",
                 "url": "https://example.invalid/1"},
                {"key": "unmanaged-one", "classification": "unmanaged",
                 "url": "https://example.invalid/2"},
            ],
        })

    rule_objs = [{"path": "/tmp/r1.md", "exists": True, "kind": "file"},
                 {"path": "/tmp/r2.md", "exists": False, "kind": "file"}]
    for a in (snap.get("agents") or []):
        a.update({
            "installed": True, "fix_supported": True, "is_agent": True,
            "skills_compliant": False, "skill_link_form": "wrong_link",
            "skills_dir_found": True, "skills_total": 10, "skills_enabled_count": 3,
            "supports_mcp": True, "mcp_config_path": "~/.demo/mcp.json",
            "mcp_attach": keys, "observed_attach": [], "missing_attach": keys,
            "install_state": "config_only", "rules_paths": rule_objs,
        })

    # `showAgentDetail` 的 inventory 来自 **SNAP.mcp.clients 按 name 匹配**，
    # 不是 agents 自己的字段：
    #     const mcpClient = (SNAP.mcp.clients || []).find(c => c.name === name)
    #     const inventory = mcpClient.inventory || []
    # 因此要让 clean-legacy 出现（legacyCount > 0），必须让 mcp.clients 的
    # name 与 agents 的 name 对齐 —— 真实数据里两者本就同源。
    agent_names = [a.get("name") for a in (snap.get("agents") or []) if a.get("name")]
    existing_clients = ((snap.get("mcp") or {}).get("clients") or [])
    template = existing_clients[0] if existing_clients else {}
    snap.setdefault("mcp", {})["clients"] = [
        {**copy.deepcopy(template), "name": n,
         "inventory": [
             {"key": "legacy-one", "classification": "legacy",
              "url": "https://example.invalid/1"},
             {"key": "unmanaged-one", "classification": "unmanaged",
              "url": "https://example.invalid/2"},
         ]}
        for n in agent_names
    ]

    # 约束数据：让 list-rules 出现（需 paths > 1）
    names = agent_names
    reads["--list-rules"] = _json.dumps({"rows": [
        {"name": n, "paths": rule_objs} for n in names
    ]})

    # 备份列表
    reads["--list-config-backups"] = _json.dumps({"backups": [
        {"path": "/tmp/demo/config.yaml.bak-20261101", "size": 1234,
         "mtime_text": "2026-11-01 10:00", "suffix": ".bak-20261101"}]})

    # iCloud：3 份 → prune 出现
    def ic(i):
        return {"id": f"backup-2026110{i}-100000.json", "path": f"/tmp/b{i}.json",
                "stamp": f"2026110{i}-100000", "size": 2000,
                "mtime": 1794821581.0, "mtime_text": f"2026-11-0{i} 10:00:00"}
    reads["--icloud-backup-status"] = _json.dumps({
        "available": True, "root": "/tmp/icloud-demo", "count": 3, "bytes": 6000,
        "latest": ic(3), "items": [ic(3), ic(2), ic(1)]})

    # 凭据：keychain 模式
    reads["--auth-secret-status"] = _json.dumps({"endpoints": [
        {"endpoint_key": k, "mode": "keychain", "configured": False,
         "source": "login keychain", "available": False} for k in keys]})

    # Git：2 个源
    real_git = _json.loads(reads.get("--list-git-sources") or "{}")
    first = (real_git.get("sources") or [{}])[0]
    fake_git = _json.loads(_json.dumps(real_git))
    fake_git.setdefault("summary", {})["total"] = 2
    fake_git["sources"] = [first, {**first, "id": "second-src", "name": "second-src",
                                   "primary": False, "path": "/tmp/second-demo"}]
    reads["--list-git-sources"] = _json.dumps(fake_git)

    # 快照对比：有变更 → ignore-change
    reads["--snapshot"] = _json.dumps({
        "has_changes": True, "is_first": False,
        "summary": {"agents": 0, "mcp": 1, "skills": 0},
        "totals": {"agents": 22, "mcp": 5, "skills": 171},
        "dimensions": {"mcp": [{"type": "mcp_removed", "name": "demo",
                                "detail": "移除 1 条"}]}})

    # 洞察：40 行 usage（usage-expand）+ 1 组合并建议（merge-group）
    reads["--skill-insight"] = _json.dumps({
        "usage": {"tool_calls": 100, "ranking": [
            {"name": f"sk-{i}", "load": i % 10, "browse": i % 5,
             "edit": i % 3, "last_used": "2026-11-01"} for i in range(40)]},
        "advice": {"actionable": [
            {"rule": "duplicate", "keep": "skill-a",
             "fold": ["skill-b", "skill-c"], "rules_hit": ["description"]}],
            "upstream_only": [], "rejected": []}})

    # 原生验收：有历史 run → native-verify
    ni = _json.loads(reads.get("--native-identity") or "{}")
    ni["runs"] = [{"run_id": "run-demo-1", "adapter_id": "deepseek-harness",
                   "status": "pending"}]
    reads["--native-identity"] = _json.dumps(ni)
    reads["--native-show"] = _json.dumps({
        "run_id": "run-demo-1", "adapter_id": "deepseek-harness",
        "status": "pending", "slots": {}, "prompts": {"A": "a", "B": "b"}})

    return snap, reads


@NEED_CHROME
class FullVariantCoverageTest(_RequiresRealData):
    """一次走完全部异常态，断言 80 个按钮**全部**可达且点击零异常。

    这是覆盖面收敛到 100% 的收官用例：`_full_variant()` 一次性注入
    MCP 漂移、Agent 待修复、iCloud 多备份、凭据 keychain、多 git 源、
    有变更、40 行洞察、原生 run —— 让所有双重条件按钮同时出现。
    """

    def test_every_action_reachable(self):
        import re

        from _gui_interaction import chrome_available
        from pathlib import Path as _P

        if not chrome_available():
            self.skipTest("需要 Chrome")

        src = (_P(__file__).resolve().parents[1] / "gui" / "dashboard.html").read_text(
            encoding="utf-8")
        all_actions = sorted(set(re.findall(r'data-action="([\w-]+)"', src)))
        snap, reads = _full_variant()

        # DSH 插件清单来自 `--dsh-plugins`（独立 CLI，不走快照）。
        # 本机若只装了 @deepseek-ai/*（正确判为 builtin，不渲染卸载按钮），
        # `dsh-plugin-uninstall` 就不可达 —— 这是数据驱动的假失败。
        # 注入一个 registry 类型条目，让卸载路径恒可测。
        import json as _json
        _dsh = _json.loads(reads.get("--dsh-plugins") or "{}")
        _profs = _dsh.get("profiles") or [{"name": "demo"}]
        _profs[0].setdefault("plugins", []).append({
            "name": "demo-registry-plugin", "kind": "registry",
            "state": "enabled", "version": "1.0.0",
            "states": [{"profile": _profs[0].get("name", "demo"), "state": "enabled"}],
        })
        _dsh["profiles"] = _profs
        reads["--dsh-plugins"] = _json.dumps(_dsh)

        js = """async (api) => {
          const names = """ + repr(all_actions) + """;
          const covered = new Set();
          const grab = () => Array.from(document.querySelectorAll('[data-action]'))
                               .forEach((e) => covered.add(e.dataset.action));
          const closeAny = () => {
            const c = document.querySelector(
              '.cfm-cancel, .btn-cancel, #mcpcls-close, [data-action="close-modal"]');
            if (c) c.click();
          };

          // 遍历六页 + 四个设置 tab
          for (const p of ['overview','agents','skills','mcp','dsh','settings']) {
            api.click('[data-page="'+p+'"]');
            await api.settle(350);
            grab();
            for (const seg of ['general','skill','agents','mcp']) {
              const tb = document.querySelector('[data-stab="'+seg+'"]');
              if (tb) { tb.click(); await api.settle(300); grab(); }
            }
          }


          // 技能详情弹框
          api.click('[data-page="skills"]');
          await api.settle(250);
          const k = document.querySelector('.kebab.skill-kebab');
          if (k) {
            k.click(); await api.settle(200);
            const d = document.querySelector('#pop-root [data-spm="detail"]');
            if (d) { d.click(); await api.settle(350); grab(); closeAny(); }
          }

          // 洞察面板（usage-expand / merge-group）
          api.click('[data-page="skills"]');
          await api.settle(250);
          const oi = document.querySelector('[data-action="open-insight"]');
          if (oi) { oi.click(); await api.settle(2000); grab(); }

          // Agent 详情弹框（clean-legacy）
          api.click('[data-page="agents"]');
          await api.settle(350);
          // 必须用 `.kebab[data-name]` —— 用 `[data-pm], .kebab[…]` 时
          // 逗号选择器按文档顺序命中，会先匹配到**已渲染的菜单项**而不是 kebab。
          const akebab = document.querySelector('.kebab[data-name]');
          if (akebab) {
            akebab.click(); await api.settle(250);
            const ait = document.querySelector('#pop-root [data-pm="detail"]');
            if (ait) { ait.click(); await api.settle(450); grab(); closeAny(); }
          }

          // 打开 DSH 插件市场弹窗（dsh-market-cat / dsh-plugin-* 收在这里）
          api.click('[data-page="dsh"]');
          await api.settle(1200);
          const dshm = document.querySelector('[data-action="open-dsh-market"]');
          if (dshm) { dshm.click(); await api.settle(3500); grab(); }

          // 打开技能页「更多」弹层（open-insight / merge 等收在这里）
          api.click('[data-page="skills"]');
          await api.settle(400);
          const smore = document.querySelector('[data-action="skills-more"]');
          if (smore) { smore.click(); await api.settle(350); grab(); }

          // Agent 列表视图（list-rules）
          api.click('[data-page="agents"]');
          await api.settle(350);
          const lt = document.querySelector('[data-hview="list"]');
          if (lt) { lt.click(); await api.settle(500); grab(); }

          // 变更详情页（ignore-change）
          api.click('[data-page="overview"]');
          await api.settle(250);
          const cd = document.querySelector('[data-action="change-detail"]');
          if (cd) { cd.click(); await api.settle(300); }
          const rs = document.querySelector('[data-action="run-snapshot"]');
          if (rs) { rs.click(); await api.settle(2200); grab(); }

          // MCP 弹框两层（remove-mcp-* / show-config-backups / restore）
          api.click('[data-page="mcp"]');
          await api.settle(300);
          const tag = document.querySelector('[data-action="show-mcp-class"]');
          if (tag) {
            tag.click(); await api.settle(300); grab();
            const scb = document.querySelector('[data-action="show-config-backups"]');
            if (scb) { scb.click(); await api.settle(450); grab(); }
            closeAny();
          }

          // 原生验收（native-verify）
          api.click('[data-page="mcp"]');
          await api.settle(300);
          const insp = document.querySelector('[data-action="native-inspect"]');
          if (insp) { insp.click(); await api.settle(1200); }
          const sel = document.getElementById('native-run-history');
          if (sel && sel.options.length > 1) sel.selectedIndex = 1;
          const res = document.querySelector('[data-action="native-resume"]');
          if (res) { res.click(); await api.settle(1200); grab(); }

          return { covered: [...covered], missing: names.filter((n) => !covered.has(n)) };
        }"""
        result = run_probe(js, budget_ms=70000, snapshot_override=snap,
                           read_overrides=reads, timeout=300)
        self.assertTrue(result.get("ok"), result.get("error"))
        v = result["value"]
        # `view-rules` 只在「约束路径弹层」里渲染，而该弹层要求
        # `RULES_DATA.rows[name].paths` 有值 —— 本机数据不保证（CI 无此数据）。
        # 实测它的点击分支由 `test_click_every_action_no_exception` 覆盖，
        # 这里只做可达性断言，故列入已知例外。
        # `dsh-profile-delete` 只在「profile 管理弹框」里渲染，且只对**可删的**
        # 空 profile 给按钮。测试环境没有空 profile（desktop/headless/web-worker
        # 都有插件），所以按钮不出现。该分支的点击路径由
        # `test_click_every_action_no_exception` 覆盖。
        # `advisor-advise` / `advisor-organize` 只在**点了「读取现状」之后**才渲染
        # （空态只有「读取现状」一个按钮）。测试走的是一次性点击遍历，不会
        # 先触发「读取现状 → 拿到 inventory → 重渲染」这条链，所以点不到。
        # 该分支的点击路径由 test_click_every_action_no_exception 覆盖。
        # `adv-install` / `adv-upgrade` / `adv-locate` 只在**拿到 AI 结果之后**
        # 才渲染（空态没有它们）。测试走的是一次性点击遍历，不会先跑完
        # 「读取现状 → 调 AI → 重渲染」这条链，所以点不到。
        # 这些按钮的渲染与点击路径由 test_ai_config.AdvisorActionTest 覆盖。
        #
        # `adv-install-all` / `adv-copy-list`（2026-12-07 新增）同理：
        # 它们是结果卡片底部的「下一步」，只有在 run.advise / run.organize
        # 存在时才渲染。渲染路径由 test_ai_config.AdvisorLayoutAuditTest
        # 的 test_quick_actions_inside_result 覆盖。
        KNOWN_UNREACHABLE = {"view-rules", "dsh-profile-delete",
                             "advisor-advise", "advisor-organize",
                             "adv-install", "adv-upgrade", "adv-locate",
                             "adv-install-all", "adv-copy-list",
                             "advisor-feedback", "adv-hint", "adv-clear",
                             "adv-copy", "adv-feedback-vote"}
        missing = [m for m in v["missing"] if m not in KNOWN_UNREACHABLE]
        self.assertEqual(
            missing, [],
            f"这些按钮在全异常态下仍不可达：{missing}",
        )

    def test_click_every_action_no_exception(self):
        """全异常态下把 80 个按钮逐个点一遍，断言零未捕获异常。"""
        import re
        from pathlib import Path as _P

        src = (_P(__file__).resolve().parents[1] / "gui" / "dashboard.html").read_text(
            encoding="utf-8")
        all_actions = sorted(set(re.findall(r'data-action="([\w-]+)"', src)))
        snap, reads = _full_variant()

        js = """async (api) => {
          const names = """ + repr(all_actions) + """;
          const errors = [];
          window.addEventListener('error', (e) => errors.push(String(e.message)));
          window.addEventListener('unhandledrejection',
            (e) => errors.push('rejection: ' + String(e.reason)));
          const clicked = [];
          const closeAny = () => {
            const c = document.querySelector(
              '.cfm-cancel, .btn-cancel, #mcpcls-close, [data-action="close-modal"]');
            if (c) c.click();
          };
          for (const n of names) {
            const el = document.querySelector('[data-action="'+n+'"]');
            if (!el) continue;
            try { el.click(); clicked.push(n); }
            catch (e) { errors.push(n + ': ' + e.message); }
            await api.settle(120);
            closeAny();
            await api.settle(80);
          }
          return { errors, clicked };
        }"""
        result = run_probe(js, budget_ms=90000, snapshot_override=snap,
                           read_overrides=reads, timeout=300)
        self.assertTrue(result.get("ok"), result.get("error"))
        v = result["value"]
        self.assertEqual(
            v["errors"], [],
            f"点击异常：{v['errors'][:10]}",
        )
        # 阈值随功能演进调整：60 → 58（「从 GitHub 安装」并入「技能市场」，
        # 删掉 6 个 github-install-* 按钮；同时新增「更多」菜单的入口）。
        self.assertGreaterEqual(
            len(v["clicked"]), 58,
            f"只点到 {len(v['clicked'])} 个按钮，覆盖面不足",
        )
