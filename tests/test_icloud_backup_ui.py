"""iCloud 备份卡片的界面契约（2026-11-16）。

## 守什么、不守什么

只守这张卡片的**顶层不变量**（规则见项目 AGENTS 的双轨约定）：

- 卡片容器与三个动作入口存在，且动作名与 `handleAction` 分发一致；
- 恢复按钮必须带 `data-id`（否则点下去拿不到备份 id，只能报错）；
- 状态行存在，且覆盖「有备份 / 尚无备份 / 不可用」三档；
- 字号/间距必须走 token，不写死 px；
- 说明文案必须保留「内容已加密 + 密钥在钥匙串」的警示 —— 这是安全边界。
  （注：卡片标题已改为「备份与恢复」，但「含密钥」仍是该段落的标题约定。）

不守内部 class 名与排版细节（那些由 `test_design_spec_contract` 的通用门禁覆盖）。
"""

from __future__ import annotations

import json
import re
import unittest
from pathlib import Path
from tests._i18n_assert import assert_has_text


def _has_text_in(case, haystack, text):
    """haystack 含该文案，或该文案已进 i18n 字典。"""
    assert_has_text(case, haystack if isinstance(haystack, str) else "", text)

ROOT = Path(__file__).resolve().parents[1]
DASHBOARD = ROOT / "gui" / "dashboard.html"


class IcloudBackupCardTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.html = DASHBOARD.read_text(encoding="utf-8")

    def test_card_container_exists(self):
        """合并后不再有独立卡片：iCloud 备份是 #cfg-port-card 里的一个分组。"""
        self.assertIn('id="cfg-port-card"', self.html)
        self.assertNotIn('id="icloud-backup-card"', self.html,
                         "已合并进 #cfg-port-card，不应再有独立卡片")
        assert_has_text(self, self.html, "iCloud 备份 · 本机灾备（含密钥）")

    def test_card_is_rendered_into_settings_panel(self):
        """卡片变量必须真的被插进设置面板，否则定义了也看不见。"""
        self.assertIn("${configPortCard}", self.html)
        panel = re.search(
            r'data-panel="general">(.*?)</div>`', self.html, re.S
        )
        self.assertIsNotNone(panel)
        self.assertIn("${configPortCard}", panel.group(1))

    def test_three_actions_present(self):
        for action in ("icloud-backup", "restore-icloud-backup", "prune-icloud-backups"):
            self.assertIn(f'data-action="{action}"', self.html, f"缺少动作入口: {action}")

    def test_actions_are_dispatched(self):
        """按钮有了但没接线 = 点了没反应，所以分发必须一起断言。"""
        for action in ("icloud-backup", "restore-icloud-backup", "prune-icloud-backups"):
            self.assertRegex(
                self.html,
                rf'else if \(a === "{re.escape(action)}"\)',
                f"动作 {action} 未在 handleAction 里分发",
            )

    def test_status_mount_point_exists(self):
        """状态行是异步加载的挂载点。只保留最新一份后不再有独立列表容器。"""
        self.assertIn('id="icloud-backup-status-line"', self.html)
        self.assertNotIn('id="icloud-backup-list"', self.html,
                         "只保留最新一份，不再需要备份列表容器")

    def test_restore_button_carries_backup_id(self):
        """恢复按钮必须带 data-id —— 否则拿不到要恢复哪一份。"""
        match = re.search(
            r'data-action="restore-icloud-backup"[^>]*data-id="\$\{escapeHtml\(latest\.id\)\}"',
            self.html,
        )
        self.assertIsNotNone(match, "恢复按钮缺少 data-id 绑定")

    def test_three_status_states_are_covered(self):
        """状态胶囊三档语义：有备份 / 尚无备份 / 不可用。

        只保留最新一份后，界面不再列清单，状态完全由这一行承载。三档缺任何一档，
        用户都会在某种真实情况下看到一个空行或错的提示。
        """
        body = re.search(
            r'async function loadIcloudBackupStatus\(\).*?\n}', self.html, re.S
        )
        self.assertIsNotNone(body, "找不到 loadIcloudBackupStatus 函数体")
        frag = body.group(0)
        _has_text_in(self, frag, "已备份")
        _has_text_in(self, frag, "尚无备份")
        _has_text_in(self, frag, "不可用")

    def test_status_loader_is_called_after_render(self):
        """状态加载必须在 renderSettings 里触发，否则永远显示「加载中」。"""
        self.assertIn("loadIcloudBackupStatus();", self.html)

    def test_uses_design_tokens_not_literal_px(self):
        """卡片内联样式不得写死 px 字号（项目 token 纪律）。"""
        card = re.search(
            r'const configPortCard = `(.*?)`;', self.html, re.S
        )
        self.assertIsNotNone(card, "找不到 configPortCard 定义")
        body = card.group(1)
        literal_font = re.findall(r"font-size:\s*\d+px", body)
        self.assertEqual([], literal_font, f"字号写死 px：{literal_font}")
        self.assertIn("var(--fs-sm)", body)

    def test_mentions_encryption(self):
        """安全说明是硬约束：必须讲清「内容已加密 + 密钥在本机钥匙串」。"""
        card = re.search(r'const configPortCard = `(.*?)`;', self.html, re.S)
        self.assertIsNotNone(card)
        body = card.group(1)
        # 2026-12-03 i18n：安全说明移进 locale/zh.json 的 tip.backupDetail，
        # 卡片里只留 data-i18n 标记。因此同时查「卡片正文」与「字典正文」。
        zh = json.loads((Path(__file__).resolve().parents[1]
                         / "locale" / "zh.json").read_text(encoding="utf-8"))
        combined = body + "\n" + "\n".join(str(v) for v in zh.values())
        assert_has_text(self, combined, "内容已加密")
        assert_has_text(self, combined, "钥匙串")

    def test_list_hides_filename_and_absolute_time(self):
        """状态行只显示相对时间，不暴露文件名与绝对时间戳。"""
        body = re.search(
            r'async function loadIcloudBackupStatus\(\).*?\n}', self.html, re.S
        )
        self.assertIsNotNone(body, "找不到 loadIcloudBackupStatus 函数体")
        frag = body.group(0)
        self.assertIn("backupTimeAgo(", frag, "状态行应显示相对时间")
        self.assertNotIn("${escapeHtml(latest.mtime_text)}", frag,
                         "状态行不应显示绝对时间戳")
        self.assertNotIn("it.filename", frag, "状态行不应把文件名当主标识展示")

    def test_restore_only_when_backup_exists(self):
        """恢复按钮只在「有备份」分支出现 —— 空态给一个必然报错的按钮是死路。"""
        body = re.search(
            r'async function loadIcloudBackupStatus\(\).*?\n}', self.html, re.S
        )
        self.assertIsNotNone(body)
        frag = body.group(0)
        empty_branch = frag.split("if (!items.length)")[1].split("return;")[0]
        self.assertNotIn("restore-icloud-backup", empty_branch,
                         "空态不应渲染恢复按钮")

    def test_points_share_export_to_export_card(self):
        """换机/分享必须指向「导出配置」（脱敏），不能让人拿备份去分享。"""
        card = re.search(r'const configPortCard = `(.*?)`;', self.html, re.S)
        self.assertIn("set.exportShare", card.group(1),
                      "导出段标题应走 set.exportShare")

    def test_single_unified_card_not_split_sections(self):
        """三段（备份 / 导出 / 导入）在同一张卡内，标题统一为「备份与恢复」。

        用户反馈过「割裂」：此前卡片标题是「配置迁移与备份」而内部又分两个
        settings-group，读起来像两个模块拼在一起。现在标题与内容语义一致。
        """
        card = re.search(r'const configPortCard = `(.*?)`;', self.html, re.S)
        self.assertIsNotNone(card)
        body = card.group(1)
        # 2026-12-03 i18n：h4 带上了 data-i18n，用正则容忍属性。
        # 2026-12-05：标题已 i18n（data-i18n="set.backup"），断言绑定该键。
        self.assertRegex(body, r'<h4[^>]*data-i18n="set.backup"', "卡片总标题应绑定 set.backup")
        # 2026-12-05：三段标题已 i18n，断言它们绑定的键。
        for key in ("set.icloud", "set.exportShare", "set.importMerge"):
            self.assertIn(key, body, f"缺少段落 {key}")


class IcloudBackupCliWiringTest(unittest.TestCase):
    """GUI 经 run_cli 调用的命令必须在 Rust 白名单内，否则一点就被拦。"""

    @classmethod
    def setUpClass(cls) -> None:
        cls.lib = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")

    def test_cli_flags_are_allowlisted(self):
        for flag in (
            "--icloud-backup",
            "--icloud-backup-status",
            "--list-icloud-backups",
            "--restore-icloud-backup",
            "--prune-icloud-backups",
            "--keep",
        ):
            self.assertIn(f'"{flag}"', self.lib, f"{flag} 未登记进 run_cli 白名单")


if __name__ == "__main__":
    unittest.main()
