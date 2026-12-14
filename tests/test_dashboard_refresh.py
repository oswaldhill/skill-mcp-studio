"""FEAT-8 护栏：每个业务页都要有就地刷新入口。

背景：快照原先只在启动时通过 ``loadManagement()`` 拉一次，而 ``switchPage()``
只切换 CSS 可见性、并不重新取数（见 dashboard.html 的 ``switchPage``）。因此用户
改完后端数据后，切到某个页面看到的仍是启动时的旧快照——若该页没有刷新按钮，就只能
重启应用，是明确的交互缺陷。

实测当时的状态：概览与 IDE/Agent 页有「刷新审计」，而 **Skills 页只有「一键合并技能」、
没有任何刷新入口**（MCP/设置页也没有，但这两页读取的是随快照一并刷新的数据，入口
统一放在承载取数的业务页即可）。

本护栏锁定两条：
1. Skills 页保留刷新按钮，且接到 ``refreshWithBtn``（复用整份快照重取，不是只重渲染）；
2. 刷新 toast 文案不写死「审计」，否则在 Skills 页会说出对不上的措辞。
"""

import re
import sys
import unittest
from pathlib import Path
from tests._gui_source import page_source
from tests._js_fn import extract_function

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

HTML = ROOT / "gui" / "dashboard.html"


def _src() -> str:
    # S10 前置：取源统一到 tests/_gui_source.page_source()，
    # 使断言不再依赖「脚本内联在 HTML 里」这一布局细节。
    return page_source()


def _section(page_id: str) -> str:
    m = re.search(r'<section id="' + page_id + r'".*?</section>', _src(), re.S)
    if not m:
        raise AssertionError(f"未找到页面区块 {page_id}")
    return m.group(0)


def _fn(name: str) -> str:
    """抽出函数体。用大括号配平（见 tests/_js_fn.py），不用易失准的正则。"""
    return extract_function(_src(), name)


class RefreshEntryTest(unittest.TestCase):
    def test_skills_page_has_refresh_button(self):
        body = _section("page-skills")
        self.assertIn(
            'data-action="refresh-skills"',
            body,
            "Skills 页缺少刷新入口：切页不重取数，用户只能重启应用",
        )

    def test_refresh_action_is_wired(self):
        src = _src()
        self.assertIn(
            'a === "refresh-skills"',
            src,
            "刷新按钮未接线，点了没反应",
        )
        # 必须复用整份快照重取，而不是仅重新渲染内存里的旧数据
        m = re.search(r'a === "refresh-skills"\)\s*(\w+)\(act\)', src)
        self.assertIsNotNone(m, "刷新处理未传按钮元素（无法进入 loading 态）")
        self.assertEqual(m.group(1), "refreshWithBtn")

    def test_refresh_rescans_snapshot(self):
        """刷新必须真的重跑取数，否则只是把旧数据重画一遍。"""
        body = _fn("refreshWithBtn")
        self.assertIn(
            "loadManagement()",
            body,
            "刷新未调用 loadManagement()，数据不会更新",
        )

    def test_toast_text_not_hardcoded_to_audit(self):
        """按钮在 Skills 页也叫「刷新技能」，toast 不能写死「审计」。"""
        body = _fn("refreshWithBtn")
        self.assertNotIn("刷新审计", body, "toast 写死了「审计」，在 Skills 页措辞不符")
        self.assertNotIn("审计已刷新", body)
        # 应复用按钮标签本身
        self.assertIn("btn.textContent", body)

    def test_label_derivation_avoids_double_prefix(self):
        """不许把「刷新」拼在标签前——否则「重新扫描」会变成病句。"""
        body = _fn("refreshWithBtn")
        self.assertNotIn(
            '`正在刷新${orig}',
            body,
            "直接用原标签会得到「正在刷新刷新审计…」",
        )


class NoStaleOnSwitchTest(unittest.TestCase):
    def test_switch_page_does_not_pretend_to_refresh(self):
        """switchPage 目前只切可见性——本护栏记录这一事实，防止误以为它取数。

        若将来给 switchPage 加了自动取数，此断言会失败，提示同步更新本文件的
        说明与 Skills 页是否需要保留按钮。
        """
        body = _fn("switchPage")
        self.assertNotIn(
            "loadManagement",
            body,
            "switchPage 已开始自动取数，请复核各页刷新按钮的必要性与本文档说明",
        )


class StartupResilienceTest(unittest.TestCase):
    """2026-12-14：冷启动时最早那批 IPC 调用会丢失，界面表现为「静默全空」。

    真机现象：页脚停在静态占位 `…`、侧栏计数全 0、设置页空白、点按钮没反应，
    **且没有任何错误提示**。根因是 `await runCli(["--management"])` 的 Promise
    永久 pending —— 既不 resolve 也不 reject，所以连 catch 都进不去。

    实测证据：40 秒内以 0.2 秒间隔采样，App 只跑过 `--snapshot`（Rust 托盘侧）
    与 8 秒后 `setTimeout` 触发的 `--skill-insight`；启动流程的 `--management`
    一次都没出现，而 8 秒后同一个 `run_cli` 完全正常。

    以下四条护栏各自守住一个「不修就复现」的点，删掉任一条都会退回静默空白。
    """

    def test_runcli_has_ipc_timeout(self):
        """runCli 必须给 IPC 加超时：否则 invoke 挂起等于永久空白。"""
        body = _fn("runCli")
        self.assertIn(
            "withTimeout", body,
            "runCli 未加超时：IPC 永久 pending 时界面不会报错，只会一直空着",
        )
        self.assertIn(
            "timeoutMs", body,
            "超时值不可覆盖：启动首屏无法收紧到更短",
        )

    def test_with_timeout_rejects_and_clears_timer(self):
        """withTimeout 必须真的 reject，且成功后清掉定时器。"""
        body = _fn("withTimeout")
        self.assertIn("setTimeout", body, "未实现超时")
        self.assertIn("reject", body, "超时未 reject，调用方无法感知")
        self.assertIn(
            "clearTimeout", body,
            "成功后未清定时器：正常返回后仍会触发一次误报超时",
        )

    def test_startup_snapshot_uses_short_timeout(self):
        """启动首屏的快照调用必须收紧超时，不能沿用默认 60 秒。"""
        m = re.search(
            r'\["--management",\s*"--format",\s*"json"\][^;]{0,120}?timeoutMs:\s*(\d+)',
            _src(),
        )
        self.assertIsNotNone(m, "启动首屏未给 --management 传 timeoutMs")
        self.assertLessEqual(
            int(m.group(1)), 20000,
            "首屏超时过长：IPC 丢失时用户要对着静态 HTML 干等一分钟",
        )

    def test_startup_retries_load_management(self):
        """启动失败必须重试一次 —— 丢失的只是最早那批 IPC，重试即可恢复。"""
        src = _src()
        self.assertRegex(
            src, r"loadManagement\(\)\.then\(",
            "启动流程未处理 loadManagement() 的返回值",
        )
        self.assertRegex(
            src,
            r"if \(ok\) return;\s*setTimeout\(\(\) => \{ loadManagement\(\); \}",
            "启动流程未重试 loadManagement()：首次 IPC 丢失后不会自行恢复",
        )

    def test_runcli_retries_on_timeout(self):
        """runCli 必须能对超时重试 —— IPC 丢失是**间歇性**的。

        实测同一份构建产物里 `--get-setting patrol_enabled` 成功、紧随其后的
        `--management` 又丢，所以只在启动流程末尾重试一次覆盖不到这些点。
        重试必须下沉到唯一的 IO 出口。
        """
        body = _fn("runCli")
        self.assertIn("retries", body, "runCli 未实现超时重试")
        self.assertIn("attempt", body, "未实现重试循环")
        self.assertIn(
            "超时", body,
            "重试判据必须只看超时：其它错误（白名单拒绝、CLI 缺失）重放也不会变",
        )

    def test_startup_snapshot_retries(self):
        """启动首屏的快照调用必须自带重试，不能只依赖末尾那一次。"""
        src = _src()
        self.assertIn(
            "retries: 2", src,
            "启动路径未给 --management 开启重试：IPC 丢失后不会自愈",
        )

    def test_startup_does_not_gate_on_window_load(self):
        """启动流程不能用 `window.load` 门控 —— 实测该事件不保证触发。

        曾用 `await load 事件` 等待，结果整个启动流程**一次都没往下走**：
        诊断留痕（localStorage 的 sms.cliCalls）里只有 8 秒后 `setTimeout`
        触发的 `--skill-insight`，探针与 `--management` 一次都没发生。
        改为固定短延迟 + 就绪探针。
        """
        src = _src()
        self.assertNotRegex(
            src,
            r'addEventListener\("load", resolve',
            "不要用 window.load 门控启动：该事件不保证触发，会把启动流程挂死",
        )
        self.assertRegex(
            src,
            r'await new Promise\(\(r\) => setTimeout\(r, \d+\)\)',
            "启动流程缺少固定短延迟：会落进 IPC 未就绪窗口",
        )

    def test_startup_probes_ipc_readiness(self):
        """启动前必须探测 IPC 就绪 —— 冷启动后通道要几秒才可用。

        探针必须直接调 `tauriInvoke` 而不是 `runCli`：后者失败会 `showBanner`，
        就绪前的几次必然失败会在首屏刷出一串「命令执行失败」，把真正的故障淹没。
        """
        src = _src()
        self.assertRegex(
            src,
            r'for \(let probe = 0; probe < \d+; probe\+\+\)',
            "启动流程未做 IPC 就绪探测：第一批 invoke 会落进未就绪窗口",
        )
        self.assertRegex(
            src,
            r'tauriInvoke\("run_cli", \{ args: \["--version", "--format", "json"\] \}\)',
            "探针应直接调 tauriInvoke，并使用只读且输出极小的 --version",
        )

    def test_readonly_cmd_retries_write_cmd_does_not(self):
        """只读命令超时默认重试一次；写命令不重试。

        实测 IPC 通道会偶发挂住：`--ai-inventory` 本身只要 1.45 秒，真机上却等满
        60 秒无响应并弹出「操作失败」。只读命令重放一次即可自愈；写命令重放可能
        重复执行（重复安装/重复删除），必须保持「只失败一次」。
        """
        src = _src()
        self.assertIn("_isWriteCommand", src, "未实现写命令判定")
        self.assertIn(
            "_isWriteCommand(args) ? 0 : 1", src,
            "默认重试策略应为：写命令 0 次、只读命令 1 次",
        )
        for cmd in ("--market-install", "--delete-skill", "--set-", "--remove-"):
            self.assertIn(
                f'"{cmd}"', src,
                f"写命令前缀表缺少 {cmd}：它会被当成只读命令重放",
            )

    def test_pop_root_does_not_swallow_actions(self):
        """收起浮层不能吞掉 data-action，否则点任何按钮都「没反应」。

        上一版把 closePop() 写成 if/else 链的第一个分支：
            if (#pop-root 有内容) closePop();
            else if (a === "diag-run") diagRun();   ← 永远走不到
        只要浮层里有残留，所有按钮都只关浮层、不执行动作，且不报错。
        """
        src = _src()
        m = re.search(
            r'if \(\$\("pop-root"\) && \$\("pop-root"\)\.innerHTML\) closePop\(\);'
            r'\s*\n\s*(else )?if \(a === "git-source-check"\)',
            src,
        )
        self.assertIsNotNone(
            m, "未找到 closePop 与 data-action 分发入口（结构已变，请复核本护栏）",
        )
        self.assertIsNone(
            m.group(1),
            "closePop() 又写回 else 分支：pop-root 有残留时会吞掉所有 data-action",
        )


if __name__ == "__main__":
    unittest.main()
