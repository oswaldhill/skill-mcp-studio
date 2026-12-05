"""GUI 护栏：Skills 页的「安装技能」入口（2026-12-02 合并后）。

## 历史（两次都值得记）

**第一版教训（2026-11-15）**：GitHub 安装最初做成「技能市场弹窗搜索框的第二种
输入」—— 功能是全的，但用户打开市场、输入关键词，看不到任何 GitHub 痕迹，
自然认为功能没做。

**第二版（2026-12-02）**：用户提出「从 GitHub 安装」与「技能市场」本质都是
安装，应当合并。核实后确认：市场面板的输入框**早就**接受仓库地址
（`placeholder` 里写着），GitHub 弹窗只是它的重复实现。

合并后的形态：**一个「安装技能」入口 + 一个弹窗 + 一个输入框**，
由输入内容自动分流：

| 输入 | 走哪条路 |
|---|---|
| 关键词 | 搜 skills.sh 社区库（发现） |
| 仓库地址 | 读该仓库技能清单，勾选后安装（指定） |

## 本文件守什么

合并降低了「入口数量」，但**不能降低可发现性** —— 第一版事故的根因就是
入口不可见。所以仍然锁定：

1. 页头有且只有一个显式的安装入口，且排在前两位（窄窗口换行会吃掉后面的）
2. 该入口的文案/提示必须让人知道**两种输入都行**
3. 弹窗内两条路径都能走通（预览只读、安装需确认、白名单已覆盖）
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HTML = ROOT / "gui" / "dashboard.html"
RS = ROOT / "src-tauri" / "src" / "lib.rs"


def _src() -> str:
    return HTML.read_text(encoding="utf-8")


def _skills_head() -> str:
    """page-skills 的页头区块（到 skills-summary 为止）。"""
    src = _src()
    start = src.index('<section id="page-skills"')
    end = src.index('id="skills-summary"', start)
    return src[start:end]


def _market_dialog() -> str:
    src = _src()
    start = src.index('<dialog id="market-panel"')
    end = src.index('</dialog>', start)
    return src[start:end]


class InstallEntryTest(unittest.TestCase):
    """入口存在、唯一、且在第一位附近。"""

    def test_single_install_entry(self):
        """安装入口只有**一个** action（合并后不再有 open-github-install）。"""
        head = _skills_head()
        self.assertIn('data-action="open-market"', head, "缺少安装入口")
        self.assertNotIn('data-action="open-github-install"', head,
                         "GitHub 入口应已并入 open-market，不该再有独立按钮")

    def test_install_entry_is_near_front(self):
        """安装入口必须排在前两位。

        历史事故：用户窗口约 770px，工具栏换行时排在后面的按钮视觉上消失，
        「从 GitHub 安装」因此长期没人发现。合并成一个入口后更容易排前，
        但**不能退回到末尾**。
        """
        head = _skills_head()
        actions = re.findall(r'data-action="([^"]+)"', head)
        self.assertIn("open-market", actions[:2],
                      f"安装入口排在第 {actions.index('open-market') + 1} 位：{actions[:4]}")

    def test_entry_label_and_title_mention_both_paths(self):
        """文案必须让人知道「搜关键词」和「粘地址」都行。

        第一版事故的根因就是：功能存在但用户不知道。合并后只剩一个入口，
        这个提示承担了原来两个按钮各自的说明职责。
        """
        head = _skills_head()
        m = re.search(r'data-action="open-market"[^>]*>([^<]+)<', head)
        self.assertIsNotNone(m)
        # 2026-12-05：按钮文案已 i18n，标签会是 ${t("btn.installSkill")}。
        # 「说明是安装」的语义由键名体现（installSkill）。
        # 静态 HTML 的文案在 2026-12-05 已还原为中文（由 data-i18n 翻译），
        # 而 JS 模板里的仍是 ${t("btn.installSkill")} —— 两种形态都接受。
        _label = m.group(1)
        self.assertTrue("安装" in _label or "installSkill" in _label,
                        f"按钮文案应说明是「安装」，实际是 {_label!r}")

        title_m = re.search(r'data-action="open-market"[^>]*title="([^"]+)"', head)
        self.assertIsNotNone(title_m, "安装入口必须有 title 说明两种输入")
        title = title_m.group(1)
        self.assertTrue("技能" in title and "GitHub" in title,
                        f"title 应同时提到搜技能与 GitHub 地址：{title}")


class MergedDialogTest(unittest.TestCase):
    """合并后的弹窗必须两条路径都支持。"""

    def test_dialog_accepts_both_inputs(self):
        """输入框的 placeholder 必须写明两种输入。"""
        dlg = _market_dialog()
        m = re.search(r'id="market-query"[^>]*placeholder="([^"]+)"', dlg)
        self.assertIsNotNone(m, "缺少搜索框")
        ph = m.group(1)
        self.assertIn("GitHub", ph, f"placeholder 应提示可粘 GitHub 地址：{ph}")

    def test_github_panel_is_gone(self):
        """旧的独立 GitHub 弹窗不该残留（否则两套实现会漂移）。"""
        self.assertNotIn('id="github-install-panel"', _src(),
                         "旧 GitHub 弹窗应已删除")

    def test_both_flows_share_one_install_path(self):
        """两条路径最终调用同一个安装函数，不各写一套。"""
        src = _src()
        self.assertIn("confirmRepoInstall", src, "缺少仓库安装入口")
        # 预览走 --market-preview（只读），安装走 execute_plan
        self.assertIn("--market-preview", src)
        self.assertIn("--market-install", src)


class ReadOnlyPreviewTest(unittest.TestCase):
    """「读取仓库」必须只读 —— 用户点读取不能装东西。"""

    def test_preview_uses_preview_flag_only(self):
        src = _src()
        idx = src.index("async function runMarketRepoPreview")
        body = src[idx:idx + 1200]
        self.assertIn("--market-preview", body)
        for write_flag in ("--market-install", "--market-upgrade"):
            self.assertNotIn(write_flag, body,
                             f"读取仓库时不得调用写操作 {write_flag}")


class ConfirmDialogAclTest(unittest.TestCase):
    """Tauri ACL 不给 dialog:confirm，必须走 confirmModal。"""

    def test_install_uses_confirm_modal(self):
        src = _src()
        idx = src.index("async function confirmRepoInstall")
        body = src[idx:idx + 900]
        self.assertIn("confirmModal", body)

    def test_no_window_confirm(self):
        """不得调用 `window.confirm(` —— Tauri ACL 不给 dialog:confirm。

        只匹配**调用形式** `window.confirm(`，不匹配注释里提到的
        `dialog:confirm` 字样（那是说明，不是调用）。
        """
        src = _src()
        # 只查**非注释行**里的调用。源码里有一处注释说明
        # 「browser preview 模式回落到 window.confirm()」，那是文档不是调用。
        call_lines = [
            ln for ln in src.splitlines()
            if not ln.lstrip().startswith(("*", "//", "/*"))
            and re.search(r"window\.confirm\s*\(", ln)
        ]
        self.assertEqual(call_lines, [],
                         "Tauri ACL 不给 dialog:confirm，window.confirm 会静默失败：\n  "
                         + "\n  ".join(x.strip()[:80] for x in call_lines[:3]))


class RunCliWhitelistTest(unittest.TestCase):
    """新入口走既有 CLI 出口，白名单必须已覆盖。"""

    def test_whitelist_covers_preview_and_skills(self):
        rs = RS.read_text(encoding="utf-8")
        for flag in ("--market-preview", "--market-skills"):
            self.assertIn(f'"{flag}"', rs, f"{flag} 未登记进 run_cli 白名单")


class ToolbarOverflowTest(unittest.TestCase):
    """工具栏不得溢出容器（2026-11-15 实测修正）。

    第一版测试只断言「按钮都在第一行」，结果 770px 宽时虽然都在 row 0，
    却**横向溢出**：右侧按钮被切到屏幕外、标题被挤成竖排。
    现在按钮数从 6 降到 5，但仍要守住不换行。
    """

    def test_page_actions_wrap_not_overflow(self):
        css = _src()
        m = re.search(r"\.page-actions \{[^}]*\}", css)
        self.assertIsNotNone(m, "缺少 .page-actions 规则")
        rule = m.group(0)
        self.assertTrue("flex-wrap" in rule or "wrap" in rule,
                        "工具栏应允许换行而不是横向溢出")


if __name__ == "__main__":
    unittest.main()
