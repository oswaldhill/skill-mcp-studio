"""第三方语言包：模板导出与导入（2026-12-03）。

## 用户诉求

> 支持导入第三方语言的 JSON，并且要提供 JSON 模板

## 两条约束

1. **键必须与 `locale/zh.json` 一致** —— 拼错的键永远查不到，
   静默接受等于让用户以为翻译生效了
2. **可以只翻部分键** —— 其余回退基准语言（中文）

## 为什么拒绝不如报出

导入时未知键**不被静默丢弃**，而是计入 `ignored` 返回给调用方。
「我翻了 300 个键，界面却没变」这种问题，只有把被拒的键列出来才查得到。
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

import i18n  # noqa: E402

HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")


class TemplateTest(unittest.TestCase):
    def test_template_has_all_base_keys(self):
        tpl = i18n.template("ja")
        base = i18n.load_messages(i18n.BASE_LANG)
        for k in base:
            if k.startswith("_"):
                continue
            with self.subTest(key=k):
                self.assertIn(k, tpl, "模板必须覆盖全部基准键")

    def test_template_has_help(self):
        """模板必须带 `_help` —— 否则用户以为要翻完所有键。"""
        tpl = i18n.template("fr")
        self.assertIn("_help", tpl)
        self.assertIn("fallback", json.dumps(tpl["_help"]))

    def test_template_meta_carries_code(self):
        tpl = i18n.template("de")
        self.assertEqual(tpl["_meta"]["code"], "de")

    def test_template_rejects_bad_code(self):
        with self.assertRaises(i18n.LocaleError):
            i18n.template("../evil")


class ImportTest(unittest.TestCase):
    def _run(self, code, data, *, overwrite=False):
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(i18n, "custom_dir", return_value=tmp):
                result = i18n.import_pack(code, data, overwrite=overwrite)
                saved = Path(tmp, f"{code}.json")
                return result, (json.loads(saved.read_text(encoding="utf-8"))
                                if saved.is_file() else None)

    def test_partial_pack_accepted(self):
        result, saved = self._run("ja", {
            "_meta": {"name": "日本語"},
            "nav.overview": "概要",
            "nav.settings": "設定",
        })
        self.assertEqual(result["accepted"], 2)
        self.assertEqual(saved["nav.overview"], "概要")
        self.assertEqual(saved["_meta"]["name"], "日本語")

    def test_unknown_keys_are_reported_not_silent(self):
        """未知键要**报出来**，不能静默丢弃。"""
        result, _ = self._run("fr", {
            "nav.overview": "Aperçu",
            "nav.overvew.typo": "错的键",
        })
        self.assertEqual(result["accepted"], 1)
        self.assertIn("nav.overvew.typo", result["ignored"])

    def test_non_string_values_rejected(self):
        result, saved = self._run("de", {
            "nav.overview": {"nested": "object"},
            "nav.settings": "Einstellungen",
        })
        self.assertEqual(result["accepted"], 1)
        self.assertIn("nav.overview", result["ignored"])
        self.assertIsInstance(saved["nav.settings"], str)

    def test_existing_pack_not_overwritten_by_default(self):
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(i18n, "custom_dir", return_value=tmp):
                i18n.import_pack("ja", {"nav.overview": "概要"})
                with self.assertRaises(i18n.LocaleError):
                    i18n.import_pack("ja", {"nav.overview": "別"})

    def test_overwrite_flag_allows_replacement(self):
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(i18n, "custom_dir", return_value=tmp):
                i18n.import_pack("ja", {"nav.overview": "概要"})
                result = i18n.import_pack("ja", {"nav.overview": "別"},
                                          overwrite=True)
                self.assertTrue(result["overwritten"])

    def test_empty_pack_rejected(self):
        with self.assertRaises(i18n.LocaleError):
            self._run("ja", {"nope": "x"})

    def test_rejects_path_traversal_code(self):
        with self.assertRaises(i18n.LocaleError):
            self._run("../etc", {"nav.overview": "x"})

    def test_custom_pack_falls_back_for_missing_keys(self):
        """只翻 2 个键，其余必须回退中文。"""
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(i18n, "custom_dir", return_value=tmp):
                i18n.import_pack("ja", {"nav.overview": "概要"})
                b = i18n.bundle("ja")
                self.assertEqual(b["messages"]["nav.overview"], "概要")
                self.assertEqual(b["messages"]["nav.settings"], "设置",
                                 "未翻译的键应回退基准语言")
                self.assertIn("nav.settings", b["missing"])


class GuiTest(unittest.TestCase):
    def test_language_card_in_default_panel(self):
        """语言卡片必须在**默认可见**的面板里。

        2026-12-03 用户反馈「设置里没有切换语言」—— 卡片原本放在
        `general` 面板（第二个标签页），默认看不到。
        """
        start = HTML.index('data-panel="appearance"')
        seg = HTML[start:start + 400]
        self.assertIn("languageCard", seg, "语言卡片应在 appearance 面板")

    def test_has_import_and_template_buttons(self):
        for action in ("locale-import", "locale-template"):
            with self.subTest(action=action):
                self.assertIn(f'data-action="{action}"', HTML)

    def test_cli_flags_registered(self):
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        for flag in ('"--locale-template"', '"--locale-import"',
                     '"--locale-code"', '"--overwrite"'):
            with self.subTest(flag=flag):
                self.assertIn(flag, parser)

    def test_rust_allowlist(self):
        rs = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
        for flag in ("--locale-template", "--locale-import",
                     "--locale-code", "--overwrite"):
            with self.subTest(flag=flag):
                self.assertIn(f'"{flag}"', rs)


if __name__ == "__main__":
    unittest.main()
