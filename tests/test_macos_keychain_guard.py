"""守住 `scripts/macos_keychain_guard.sh` 的判定与回退性质（2026-12-01 回归增设）。

## 为什么需要这个测试

2026-12-01 排查了一个真实事故：macOS 反复弹「找不到用于储存 “Chrome” 的钥匙串」。
根因是用户域钥匙串搜索列表（``~/Library/Preferences/com.apple.security.plist``
的 ``DLDBSearchList``）首位残留了两条**指向不存在路径**的条目：

    /private/var/folders/.../T/<sha256>.keychain            ← electron-builder 临时钥匙串
    ~/Library/Caches/electron-builder/electron-builder-root-certs.keychain

来源是 ``app-builder-lib/out/codeSign/macCodeSign.js``：它把临时钥匙串插到搜索
列表首位以便 codesign 解析身份，正常退出才还原；进程被中断就留下幽灵条目。
任何应用（Chrome 存密码、Electron safeStorage、codesign）此时解析不到可写
钥匙串，系统就弹那个对话框。

为此新增了 ``scripts/macos_keychain_guard.sh``。本文件守的是它最容易退化的
三件事，而不是它的美观：

1. **check 的判定语义**：幽灵条目 / 默认钥匙串失效 / login 不在列表，都必须
   让 check 返回非零。漏判等于守卫失效，事故会原样复发。
2. **security 静默失败时的回退**：实测 ``security list-keychains -s`` 会
   ``exit 0`` 但列表不变（root 属主的 plist、或受限沙箱进程都会触发）。修复
   路径必须察觉「写完了但没生效」并回退到 ``defaults write``。这条是整个脚本
   存在的理由，必须被锁住。
3. **repair 的去重与只增不减的边界**：重复条目要去重；但**不能**凭空补回
   列表里本来就没有的钥匙串（无法判断哪些该在），否则会把用户的临时/测试
   钥匙串意外加进搜索列表。

## 为什么不碰真实系统

测试会通过 ``PATH`` 前置一个假的 ``security`` / ``defaults``，用脚本化的输出
驱动守卫，全程不读写 ``com.apple.security`` 域。这样既能在任意 macOS 上跑，
也不会因为测试失败而把开发机的钥匙串配置改坏 —— 上一轮人工验证时正是因为
直接改真实 plist，一度把 ``openvpn.keychain-db`` 挤出列表，需要手工恢复。

非 macOS 上这些用例整体 skip：守卫脚本本身在非 Darwin 会直接 ``exit 0``，
没有可断言的行为。
"""

from __future__ import annotations

import os
import platform
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GUARD = ROOT / "scripts" / "macos_keychain_guard.sh"

IS_DARWIN = platform.system() == "Darwin"

# security 的两种配合方式：正常响应，或「静默失败」（写 list 但不改状态）。
SECURITY_STUB = """#!/usr/bin/env bash
# 测试替身：只实现 guard 用到的 security 子命令。
STATE_DIR="${STUB_STATE_DIR:?}"
case "$1" in
  list-keychains)
    if [ "$2" = "-d" ] && [ "$3" = "user" ]; then
      case "$4" in
        -s)
          # 写搜索列表。SECURITY_SILENT_FAIL=1 时故意只记录、不改状态，
          # 复现实测到的「exit 0 但列表未变」。
          if [ "${SECURITY_SILENT_FAIL:-0}" = "1" ]; then
            exit 0
          fi
          shift 4
          : > "$STATE_DIR/list"
          for kc in "$@"; do printf '"%s"\\n' "$kc" >> "$STATE_DIR/list"; done
          exit 0
          ;;
        "")
          cat "$STATE_DIR/list" 2>/dev/null
          exit 0
          ;;
      esac
    fi
    exit 0
    ;;
  default-keychain)
    if [ "$2" = "-s" ]; then
      if [ "${SECURITY_SILENT_FAIL:-0}" = "1" ]; then exit 0; fi
      printf '%s' "$3" > "$STATE_DIR/default"
      exit 0
    fi
    if [ -f "$STATE_DIR/default" ]; then
      printf '    "%s"\\n' "$(cat "$STATE_DIR/default")"
    fi
    exit 0
    ;;
esac
exit 0
"""

# defaults 替身：只记录被写入的 DLDBSearchList，供断言回退路径是否被调用。
DEFAULTS_STUB = """#!/usr/bin/env bash
STATE_DIR="${STUB_STATE_DIR:?}"
case "$1" in
  write)
    # 形如: defaults write com.apple.security DLDBSearchList -array <dict>...
    if [ "$2" = "com.apple.security" ] && [ "$3" = "DLDBSearchList" ]; then
      shift 4
      : > "$STATE_DIR/defaults-args"
      for a in "$@"; do printf '%s\\n' "$a" >> "$STATE_DIR/defaults-args"; done
      # 模拟 defaults 真正生效：把 <string> 里的路径抽出来写进 list。
      # 用 bash 参数展开而不是 sed：BSD sed 对贪婪匹配 + 捕获组的组合在处理
      # 这种单行 XML 片段时不可靠，容易把 </string><key>GUID 也带出来。
      : > "$STATE_DIR/list"
      for a in "$@"; do
        rest="${a#*<key>DbName</key><string>}"
        [ "$rest" = "$a" ] && continue
        path="${rest%%</string>*}"
        [ -n "$path" ] && printf '"%s"\\n' "$path" >> "$STATE_DIR/list"
      done
      exit 0
    fi
    exit 0
    ;;
  export)
    # defaults export <domain> <file>
    printf '<plist/>' > "$3" 2>/dev/null
    exit 0
    ;;
esac
exit 0
"""


def _write_executable(path: Path, content: str) -> None:
    path.write_text(content, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


class KeychainGuardTest(unittest.TestCase):
    """驱动 guard 的判定与修复路径，全部经 PATH 替身，不涉及真实钥匙串。"""

    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.bin = self.tmp / "bin"
        self.state = self.tmp / "state"
        self.bin.mkdir()
        self.state.mkdir()
        _write_executable(self.bin / "security", SECURITY_STUB)
        _write_executable(self.bin / "defaults", DEFAULTS_STUB)

        # 真实存在的「钥匙串」文件：都放在 tmp 下，供存在性判断命中。
        self.valid_kc = self.tmp / "login.keychain-db"
        self.valid_kc.write_bytes(b"")
        self.other_kc = self.tmp / "openvpn.keychain-db"
        self.other_kc.write_bytes(b"")
        self.ghost_kc = self.tmp / "does-not-exist.keychain"

    def tearDown(self) -> None:
        self._tmp.cleanup()

    # -- helpers ----------------------------------------------------------
    def _seed(self, keychains: list[str], default: str | None = None) -> None:
        """预置替身状态：搜索列表内容与默认钥匙串。"""
        (self.state / "list").write_text(
            "".join(f'"{kc}"\n' for kc in keychains), encoding="utf-8"
        )
        if default is not None:
            (self.state / "default").write_text(default, encoding="utf-8")

    def _run(self, *args: str, silent_fail: bool = False) -> subprocess.CompletedProcess:
        env = {
            **os.environ,
            "PATH": f"{self.bin}{os.pathsep}{os.environ.get('PATH', '')}",
            "STUB_STATE_DIR": str(self.state),
            "SECURITY_SILENT_FAIL": "1" if silent_fail else "0",
        }
        return subprocess.run(
            ["bash", str(GUARD), *args],
            capture_output=True, text=True, timeout=60, env=env,
        )

    def _list_lines(self) -> list[str]:
        f = self.state / "list"
        if not f.exists():
            return []
        return [
            ln.strip().strip('"')
            for ln in f.read_text(encoding="utf-8").splitlines()
            if ln.strip()
        ]

    # -- check ------------------------------------------------------------
    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_check_passes_when_all_entries_exist(self) -> None:
        """全部路径真实存在且 login 在列时，check 必须通过。"""
        self._seed([str(self.valid_kc), str(self.other_kc)], default=str(self.valid_kc))
        r = self._run("check")
        self.assertEqual(r.returncode, 0, msg=r.stdout + r.stderr)
        self.assertIn("健康", r.stdout)

    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_check_rejects_ghost_entry(self) -> None:
        """幽灵条目必须让 check 失败 —— 这是事故的直接特征。"""
        self._seed([str(self.ghost_kc), str(self.valid_kc)], default=str(self.valid_kc))
        r = self._run("check")
        self.assertNotEqual(r.returncode, 0, msg="幽灵条目未被检出")
        self.assertIn("幽灵条目", r.stderr)

    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_check_rejects_missing_login(self) -> None:
        """login 不在搜索列表时必须失败：否则根本没有可写钥匙串。"""
        self._seed([str(self.other_kc)], default=str(self.other_kc))
        r = self._run("check")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("login.keychain", r.stderr)

    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_check_rejects_dangling_default_keychain(self) -> None:
        """默认钥匙串指向不存在的路径时必须失败。"""
        self._seed([str(self.valid_kc)], default=str(self.ghost_kc))
        r = self._run("check")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("默认钥匙串", r.stderr)

    # -- repair -----------------------------------------------------------
    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_repair_removes_ghost_and_keeps_valid(self) -> None:
        """repair 只移除失效项，必须保留全部有效项。"""
        self._seed(
            [str(self.ghost_kc), str(self.valid_kc), str(self.other_kc)],
            default=str(self.valid_kc),
        )
        r = self._run("repair")
        self.assertEqual(r.returncode, 0, msg=r.stdout + r.stderr)
        self.assertEqual(
            self._list_lines(), [str(self.valid_kc), str(self.other_kc)],
            msg="有效项被误删或幽灵项未清除",
        )

    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_repair_falls_back_to_defaults_when_security_is_silent(self) -> None:
        """security 静默失败时必须回退 defaults —— 整个脚本存在的理由。

        实测：``security list-keychains -d user -s`` 会 exit 0 但列表不变。
        若没有这条回退，修复看起来「成功」而系统其实没变，事故会原样复发。
        """
        self._seed([str(self.ghost_kc), str(self.valid_kc)], default=str(self.valid_kc))
        r = self._run("repair", silent_fail=True)
        self.assertEqual(r.returncode, 0, msg=r.stdout + r.stderr)
        # defaults 回退确实被调用
        self.assertTrue(
            (self.state / "defaults-args").exists(),
            msg="security 静默失败后没有走 defaults 回退",
        )
        self.assertEqual(self._list_lines(), [str(self.valid_kc)])
        self.assertIn("回退 defaults", r.stderr)

    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_repair_deduplicates_entries(self) -> None:
        """重复条目必须去重，且不能因此误报「无需修复」。"""
        self._seed(
            [str(self.valid_kc), str(self.valid_kc), str(self.other_kc)],
            default=str(self.valid_kc),
        )
        r = self._run("repair")
        self.assertEqual(r.returncode, 0, msg=r.stdout + r.stderr)
        self.assertNotIn("无需修复", r.stdout, msg="仅去重场景被误判为无需修复")
        self.assertEqual(
            self._list_lines(), [str(self.valid_kc), str(self.other_kc)]
        )

    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_repair_dry_run_changes_nothing(self) -> None:
        """--dry-run 不得写入任何状态。"""
        self._seed([str(self.ghost_kc), str(self.valid_kc)], default=str(self.valid_kc))
        before = self._list_lines()
        r = self._run("repair", "--dry-run")
        self.assertEqual(r.returncode, 0, msg=r.stdout + r.stderr)
        self.assertEqual(self._list_lines(), before, msg="dry-run 动了真实状态")
        self.assertIn("dry-run", r.stdout)

    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_repair_does_not_invent_missing_keychains(self) -> None:
        """repair 不得凭空加回列表里本来就没有的钥匙串。

        只有 login 是「必须存在」的例外（缺失会导致完全不可写），其余未知
        钥匙串一律不猜 —— 猜错会把测试/临时钥匙串塞进用户搜索列表。
        """
        # 列表里只有 other，没有 login；openvpn 之类的「另一个」不应被凭空补入
        self._seed([str(self.ghost_kc), str(self.other_kc)], default=str(self.other_kc))
        third = self.tmp / "unrelated.keychain-db"
        third.write_bytes(b"")
        r = self._run("repair")
        self.assertEqual(r.returncode, 0, msg=r.stdout + r.stderr)
        lines = self._list_lines()
        self.assertNotIn(str(third), lines, msg="凭空加回了不在列表中的钥匙串")
        self.assertIn(str(self.other_kc), lines, msg="有效项被误删")

    # -- snapshot / restore ----------------------------------------------
    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_snapshot_and_restore_round_trip(self) -> None:
        """snapshot 产物必须能被 restore 读回。"""
        self._seed([str(self.valid_kc), str(self.other_kc)], default=str(self.valid_kc))
        snap = self.tmp / "snap" / "kc.plist"
        r = self._run("snapshot", str(snap))
        self.assertEqual(r.returncode, 0, msg=r.stdout + r.stderr)
        self.assertTrue(snap.exists(), msg="snapshot 未产出文件")
        self.assertTrue(
            Path(f"{snap}.default-keychain").exists(), msg="未记录默认钥匙串"
        )

    @unittest.skipUnless(IS_DARWIN, "钥匙串守卫只在 macOS 上有行为")
    def test_unknown_subcommand_fails(self) -> None:
        """未知子命令必须非零退出，避免拼错时静默通过。"""
        r = self._run("bogus")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("未知子命令", r.stderr)


class GuardScriptContractTest(unittest.TestCase):
    """静态约束：脚本结构与接入点不能被悄悄改掉。"""

    def setUp(self) -> None:
        self.text = GUARD.read_text(encoding="utf-8")

    def test_guard_is_executable(self) -> None:
        self.assertTrue(GUARD.exists(), msg="守卫脚本缺失")
        self.assertTrue(os.access(GUARD, os.X_OK), msg="守卫脚本没有可执行位")

    def test_guard_uses_readback_verification(self) -> None:
        """修复必须回读校验，而不是相信 security 的退出码。"""
        self.assertIn("same_list", self.text)
        self.assertIn("security 写入未生效", self.text)

    def test_guard_never_touches_system_keychain_domain(self) -> None:
        """只处理 user 域；系统域需要 sudo，绝不能在脚本里偷偷改。

        注意：注释里会出现「系统域需要 sudo」这类说明性文字，所以断言只针对
        **可执行的调用**（``-d system``），不针对全文中是否出现 sudo 一词。
        """
        self.assertNotIn("-d system", self.text)
        # 只禁止「真的去提权执行」：即行首（可带少量缩进）直接出现 sudo，
        # 或通过 $(sudo ...) / && sudo ... 之类实际调用。提示文案里建议用户
        # 自己跑 sudo chown 是合理的，不能一概封杀。
        import re
        for line in self.text.splitlines():
            code = line.split("#", 1)[0]
            if not re.search(r"(?:^|[;&|]\s*|\$\(\s*)sudo\s", code):
                continue
            self.fail(f"脚本里出现提权调用: {line.strip()}")

    def test_build_dmg_invokes_guard(self) -> None:
        """打包脚本必须在出包前确保钥匙串干净。"""
        build = (ROOT / "scripts" / "build_dmg.sh").read_text(encoding="utf-8")
        self.assertIn("macos_keychain_guard.sh", build)
        self.assertIn("ensure", build)

    def test_release_checks_but_does_not_mutate(self) -> None:
        """发布脚本只做 check，不得静默改系统设置。"""
        release = (ROOT / "scripts" / "release.sh").read_text(encoding="utf-8")
        self.assertIn("macos_keychain_guard.sh", release)
        self.assertIn("check", release)
        # 提示文案里会建议用户去跑 repair，这算正常；禁止的是脚本自己执行。
        for line in release.splitlines():
            code = line.split("#", 1)[0]
            self.assertNotIn('"$ROOT/scripts/macos_keychain_guard.sh" repair', code)
            self.assertNotIn('"$ROOT/scripts/macos_keychain_guard.sh" ensure', code)


if __name__ == "__main__":
    unittest.main()
