"""DeepSeek Harness 0.2.2-rc.5 版本兼容与 out_of_scope 隔离的回归。

覆盖 2026-11-22 升级适配的全部约束：

1. rc.1 继续兼容（旧基线不被破坏）；
2. rc.5 成功支持（版本 + 入口 SHA 双命中）；
3. 未知版本拒绝（不做通配放行）；
4. 配置指纹不符拒绝；
5. 并发修改拒绝；
6. 写入后可回滚；
7. OpenCode 等未配置客户端保持 out_of_scope；
8. Codex 与 WorkBuddy 配置不受 DeepSeek 改动影响。

所有用例都在临时目录里构造夹具，不触碰真实宿主、不读凭据、不发网络请求。
"""
import json
import plistlib
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'core'))

from native_identity import NativeIdentityError, NativeIdentityService  # noqa: E402
from native_patch import (SUPPORTED_BASELINES, baseline_for,  # noqa: E402
                          is_supported_version, native_patch_spec, supported_versions)

URL = 'https://mcp.example.test/mcp'
RC1 = '0.2.2-rc.1'
RC5 = '0.2.2-rc.5'

CORDIS = ('# keep me\n'
          '- insert:\n'
          '    - id: mcp-hermes\n'
          '      name: "@deepseek-ai/dsh-mcp-client"\n'
          '      config:\n'
          '        serverName: hermes\n'
          '        transport: streamable-http\n'
          '        url: ' + URL + '\n'
          '        headers:\n'
          '          Authorization: !!js "runtimeReference()"\n'
          '    - id: mcp-other\n'
          '      name: "@deepseek-ai/dsh-mcp-client"\n'
          '      config:\n'
          '        serverName: other\n'
          '        transport: streamable-http\n'
          '        url: https://other.example.test/mcp\n'
          '- id: model-guard\n'
          '  name: dsh-plugin-model-guard\n'
          '  config:\n'
          '    enabled: true\n')


class VersionTableTest(unittest.TestCase):
    """版本兼容表本身。"""

    def test_both_versions_listed(self):
        versions = supported_versions()
        self.assertIn(RC1, versions)
        self.assertIn(RC5, versions)

    def test_unknown_version_rejected(self):
        for bogus in ('0.2.2-rc.6', '0.2.3', '0.2.2', '0.2.2-rc.1 ', 'ANY', ''):
            self.assertFalse(is_supported_version(bogus), bogus)

    def test_baselines_are_distinct(self):
        """两个版本的入口 SHA 必须不同，否则"按 SHA 反查版本"会歧义。"""
        shas = [SPEC['entry_sha256'] for SPEC in SUPPORTED_BASELINES.values()]
        self.assertEqual(len(shas), len(set(shas)))

    def test_baseline_lookup_by_sha(self):
        version, spec = baseline_for(SUPPORTED_BASELINES[RC5]['entry_sha256'])
        self.assertEqual(version, RC5)
        self.assertEqual(spec['entry_size'], 59920)
        version, spec = baseline_for('0' * 64)
        self.assertIsNone(version)
        self.assertIsNone(spec)


class _Fixture(unittest.TestCase):
    """构造一个假的 DeepSeek Harness.app（含 asar）与配置。"""

    version = RC5
    entry_bytes = b''

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.home = Path(self.temp.name) / 'home'
        self.apps = Path(self.temp.name) / 'apps'
        self.home.mkdir()
        contents = self.apps / 'DeepSeek Harness.app/Contents'
        (contents / 'Resources').mkdir(parents=True)
        (contents / 'Info.plist').write_bytes(
            plistlib.dumps({'CFBundleShortVersionString': self.version}))
        self.config = self.home / '.dsh/profiles/desktop/cordis.patch.yml'
        self.config.parent.mkdir(parents=True)
        self.config.write_text(CORDIS)
        self.svc = NativeIdentityService(home=self.home, app_root=self.apps, system='Darwin')
        self.endpoint = {'name': 'hermes', 'url': URL, 'auth_mode': 'token'}


class Rc5SupportTest(_Fixture):
    version = RC5

    def test_rc5_supported_by_patched_probe(self):
        with patch.object(NativeIdentityService, '_native_baseline', return_value=(RC5, 'x')):
            row = self.svc.inspect('dsh')
        self.assertTrue(row['installed'])
        self.assertTrue(row['supported_version'])
        self.assertEqual(row['app_version'], RC5)
        self.assertEqual(row['native_baseline_version'], RC5)
        self.assertIn(RC1, row['supported_versions'])
        self.assertIn(RC5, row['supported_versions'])

    def test_rc5_plan_is_ready_and_scoped(self):
        with patch('native_identity.native_patch_spec',
                   return_value={'content': 'patched', 'manifest': {'version': RC5}}), \
                patch.object(NativeIdentityService, '_native_baseline', return_value=(RC5, 'x')):
            plan = self.svc.plan('dsh', self.endpoint)
        self.assertEqual(plan['status'], 'ready')
        self.assertEqual(plan['adapter_id'], 'deepseek-harness')
        self.assertRegex(plan['plan_hash'], r'^[0-9a-f]{64}$')
        self.assertEqual(plan['reload_action'], 'wait_until_host_idle_then_native_reload')
        self.assertEqual(plan['queue_action'], 'none')
        self.assertFalse(plan['credential_values_included'])
        blob = json.dumps(plan).lower()
        for out_of_scope in ('opencode', 'cursor', 'claude', 'trae', 'vscode', 'copilot'):
            self.assertNotIn(out_of_scope, blob)


class Rc1StillSupportedTest(_Fixture):
    version = RC1

    def test_rc1_still_supported(self):
        with patch.object(NativeIdentityService, '_native_baseline', return_value=(RC1, 'x')):
            row = self.svc.inspect('dsh')
        self.assertTrue(row['supported_version'])
        self.assertEqual(row['app_version'], RC1)


class UnknownVersionTest(_Fixture):
    version = '0.2.2-rc.6'

    def test_unknown_version_not_supported(self):
        with patch.object(NativeIdentityService, '_native_baseline', return_value=(None, None)):
            row = self.svc.inspect('dsh')
        self.assertTrue(row['installed'])
        self.assertFalse(row['supported_version'])

    def test_unknown_version_blocks_plan(self):
        with patch.object(NativeIdentityService, '_native_baseline', return_value=(None, None)):
            plan = self.svc.plan('dsh', self.endpoint)
        self.assertEqual(plan['status'], 'blocked')
        self.assertEqual(plan['error_code'], 'native_host_absent_or_unsupported_version')


class VersionShaMismatchTest(_Fixture):
    """版本号在白名单，但入口 SHA 不属于该版本 —— 必须判不支持。"""

    version = RC5

    def test_version_ok_but_baseline_mismatch_rejected(self):
        # 声明是 rc.5，实测基线却反查到 rc.1
        with patch.object(NativeIdentityService, '_native_baseline', return_value=(RC1, 'x')):
            row = self.svc.inspect('dsh')
        self.assertFalse(row['supported_version'])

    def test_version_ok_but_no_baseline_rejected(self):
        with patch.object(NativeIdentityService, '_native_baseline', return_value=(None, None)):
            row = self.svc.inspect('dsh')
        self.assertFalse(row['supported_version'])


class FingerprintMismatchTest(_Fixture):
    version = RC5

    def test_wrong_plan_hash_rejected(self):
        with patch('native_identity.native_patch_spec',
                   return_value={'content': 'patched', 'manifest': {'version': RC5}}), \
                patch.object(NativeIdentityService, '_native_baseline', return_value=(RC5, 'x')):
            with self.assertRaises(NativeIdentityError) as ctx:
                self.svc.apply('dsh', self.endpoint, '0' * 64)
        self.assertEqual(str(ctx.exception), 'blocked_or_stale_native_plan')
        # 拒绝时不得留下任何写入
        self.assertEqual(self.config.read_text(), CORDIS)


class ConcurrentModificationTest(_Fixture):
    version = RC5

    def test_concurrent_edit_rejected(self):
        with patch('native_identity.native_patch_spec',
                   return_value={'content': 'patched', 'manifest': {'version': RC5}}), \
                patch.object(NativeIdentityService, '_native_baseline', return_value=(RC5, 'x')):
            plan = self.svc.plan('dsh', self.endpoint)
            # 模拟 plan 与 apply 之间有人改了配置
            self.config.write_text(CORDIS + '- id: injected\n  name: other\n')
            with self.assertRaises(NativeIdentityError):
                self.svc.apply('dsh', self.endpoint, plan['plan_hash'])


class RollbackTest(_Fixture):
    version = RC5

    def test_apply_then_rollback_restores_exactly(self):
        before = CORDIS
        with patch('native_identity.native_patch_spec',
                   return_value={'content': 'patched', 'manifest': {'version': RC5}}), \
                patch.object(NativeIdentityService, '_native_baseline', return_value=(RC5, 'x')):
            plan = self.svc.plan('dsh', self.endpoint)
            receipt = self.svc.apply('dsh', self.endpoint, plan['plan_hash'])
            self.assertIn(receipt['status'], ('applied', 'unchanged'))
            after = self.config.read_text()
            if receipt['status'] == 'applied':
                self.assertNotEqual(after, before)
            self.svc.rollback(receipt['receipt_id'])
            self.assertEqual(self.config.read_text(), before)

    def test_untouched_entries_preserved(self):
        """非目标条目（mcp-other、model-guard、注释）必须原样保留。"""
        with patch('native_identity.native_patch_spec',
                   return_value={'content': 'patched', 'manifest': {'version': RC5}}), \
                patch.object(NativeIdentityService, '_native_baseline', return_value=(RC5, 'x')):
            plan = self.svc.plan('dsh', self.endpoint)
            self.svc.apply('dsh', self.endpoint, plan['plan_hash'])
        text = self.config.read_text()
        self.assertIn('# keep me', text)
        self.assertIn('mcp-other', text)
        self.assertIn('model-guard', text)
        self.assertIn('Authorization: !!js "runtimeReference()"', text)


class OutOfScopeIsolationTest(_Fixture):
    """OpenCode 等客户端不得被自动注册、修复或纳入原生验收。"""

    version = RC5

    def test_out_of_scope_clients_not_reachable_via_adapter(self):
        for name in ('opencode', 'cursor', 'claude-code', 'trae', 'vscode'):
            with self.assertRaises(NativeIdentityError) as ctx:
                self.svc._host(name)
            self.assertEqual(str(ctx.exception), 'unsupported_native_host')

    def test_only_three_hosts_registered(self):
        from native_identity import HOSTS
        self.assertEqual(set(HOSTS), {'workbuddy', 'deepseek-harness'})

    def test_host_names_cover_supported_scope(self):
        """adapter_id 别名只解析到受支持宿主；其余一律 unsupported。"""
        from native_identity import adapter_id
        for alias in ('workbuddy', 'codebuddy', 'dsh', 'deepseek', 'deepseek-harness'):
            self.assertIn(adapter_id(alias), ('workbuddy', 'deepseek-harness'))
        for bogus in ('opencode', 'cursor', 'claude', 'trae', 'vscode', 'copilot'):
            with self.assertRaises(NativeIdentityError):
                adapter_id(bogus)


class CrossClientUnaffectedTest(_Fixture):
    """DeepSeek 的 apply 不得改动 Codex / WorkBuddy 的配置。"""

    version = RC5

    def test_codex_and_workbuddy_untouched(self):
        codex = self.home / '.codex/config.toml'
        codex.parent.mkdir(parents=True)
        codex.write_text('[mcp_servers.hermes]\nurl = "' + URL + '"\n')
        workbuddy = self.home / '.workbuddy/mcp.json'
        workbuddy.parent.mkdir(parents=True)
        workbuddy.write_text(json.dumps({'mcpServers': {'WorkBuddy': {'url': URL}}}, indent=2) + '\n')
        codex_before = codex.read_text()
        wb_before = workbuddy.read_text()
        with patch('native_identity.native_patch_spec',
                   return_value={'content': 'patched', 'manifest': {'version': RC5}}), \
                patch.object(NativeIdentityService, '_native_baseline', return_value=(RC5, 'x')):
            plan = self.svc.plan('dsh', self.endpoint)
            receipt = self.svc.apply('dsh', self.endpoint, plan['plan_hash'])
        self.assertEqual(codex.read_text(), codex_before)
        self.assertEqual(workbuddy.read_text(), wb_before)
        # 回执里也不应出现这两个文件
        paths = [item['path'] for item in receipt.get('files', [])]
        self.assertFalse(any('.codex' in p for p in paths))
        self.assertFalse(any('.workbuddy' in p for p in paths))


class NativePatchSpecGuardTest(unittest.TestCase):
    """native_patch_spec 拒绝未知基线（不做通配）。"""

    def test_declared_version_must_match_detected(self):
        """显式 version 与实测入口不符时拒绝。"""
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        app = Path(temp.name) / 'DeepSeek Harness.app'
        (app / 'Contents/Resources').mkdir(parents=True)
        (app / 'Contents/Resources/app.asar').write_bytes(b'not a real asar')
        with self.assertRaises(ValueError):
            native_patch_spec(app, version=RC5)


if __name__ == '__main__':
    unittest.main()


class WorkBuddyVersionTest(unittest.TestCase):
    """WorkBuddy 版本白名单：5.9.3 与 5.11.3 支持，其余拒绝。

    2026-11-22：宿主实际已升到 5.11.3，适配器原先只认 5.9.3，
    supported_version=false。实测两版配置形态一致（mcpServers 字典 /
    WorkBuddy 连接键 / headers.Authorization / 0600 权限），故纳入白名单。
    """

    def _svc(self, version):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        home = Path(temp.name) / 'home'
        apps = Path(temp.name) / 'apps'
        home.mkdir()
        contents = apps / 'WorkBuddy.app/Contents'
        contents.mkdir(parents=True)
        (contents / 'Info.plist').write_bytes(
            plistlib.dumps({'CFBundleShortVersionString': version}))
        return NativeIdentityService(home=home, app_root=apps, system='Darwin')

    def test_supported_versions_listed(self):
        from native_identity import HOSTS
        self.assertEqual(HOSTS['workbuddy']['versions'], ('5.9.3', '5.11.3'))

    def test_both_supported_versions_accepted(self):
        for version in ('5.9.3', '5.11.3'):
            row = self._svc(version).inspect('workbuddy')
            self.assertTrue(row['supported_version'], version)
            self.assertEqual(row['app_version'], version)
            self.assertIn(version, row['supported_versions'])

    def test_unknown_version_rejected(self):
        for bogus in ('5.11.2', '5.12.0', '6.0.0', ''):
            row = self._svc(bogus).inspect('workbuddy')
            self.assertFalse(row['supported_version'], bogus)

    def test_supported_versions_exposed_even_when_unsupported(self):
        """不支持的版本也要回显白名单，便于用户知道该升/降到哪里。"""
        row = self._svc('5.12.0').inspect('workbuddy')
        self.assertEqual(row['supported_versions'], ['5.9.3', '5.11.3'])

    def test_non_darwin_never_supported(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        home = Path(temp.name) / 'home'
        apps = Path(temp.name) / 'apps'
        home.mkdir()
        contents = apps / 'WorkBuddy.app/Contents'
        contents.mkdir(parents=True)
        (contents / 'Info.plist').write_bytes(
            plistlib.dumps({'CFBundleShortVersionString': '5.11.3'}))
        svc = NativeIdentityService(home=home, app_root=apps, system='Linux')
        self.assertFalse(svc.inspect('workbuddy')['supported_version'])
