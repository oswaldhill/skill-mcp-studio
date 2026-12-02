"""界面多语言（2026-12-02）。

## 结构

| 位置 | 作用 |
|---|---|
| `locale/zh.json` | **基准语言**，缺键一律回退到这里 |
| `locale/en.json` | 内置英文 |
| `data/locales/*.json` | 自定义语言包（可只写几个键覆盖） |

## 为什么中文是基准

界面原文全是中文，`zh.json` 就是「原文的键名映射」。这样英文包缺键时
界面显示中文，而不是 `nav.overview` 这样的裸键名。

## 本文件守什么

* 两个内置包**键集一致**（新增文案必须同步翻译，否则测试失败）
* 非法语言代码被拒（防目录穿越）
* 缺键时 `bundle()` 如实报出 `missing`
* 前端查不到键时**原样返回键名**（不猜、不吞）
"""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

import i18n  # noqa: E402

HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")


def _keys(code: str) -> set:
    data = json.loads((ROOT / "locale" / f"{code}.json").read_text(encoding="utf-8"))
    return {k for k in data if not k.startswith("_")}


class BuiltinPacksTest(unittest.TestCase):
    def test_base_and_en_key_sets_match(self):
        """两个内置包必须键集一致 —— 否则界面会出现「一半中文一半英文」。"""
        zh, en = _keys("zh"), _keys("en")
        self.assertEqual(zh - en, set(), f"英文包缺这些键：{sorted(zh - en)}")
        self.assertEqual(en - zh, set(), f"英文包多出这些键：{sorted(en - zh)}")

    def test_base_pack_is_zh(self):
        self.assertEqual(i18n.BASE_LANG, "zh")

    def test_packs_are_flat_string_maps(self):
        """语言包只能是 `key: string`，不能嵌套对象。

        嵌套会让前端查表变成多级访问，且缺一层就静默 undefined。
        """
        for code in ("zh", "en"):
            data = json.loads((ROOT / "locale" / f"{code}.json").read_text(encoding="utf-8"))
            for k, v in data.items():
                if k == "_meta":
                    self.assertIsInstance(v, dict)
                    continue
                with self.subTest(code=code, key=k):
                    self.assertIsInstance(v, str, f"{code}.{k} 不是字符串")


class ValidationTest(unittest.TestCase):
    def test_rejects_path_traversal(self):
        for bad in ("../etc", "../../x", "a/b", "a\\b", ""):
            with self.subTest(bad=bad):
                with self.assertRaises(i18n.LocaleError):
                    i18n.validate_code(bad)

    def test_accepts_valid_codes(self):
        for good in ("zh", "en", "en-GB", "zh-Hant"):
            with self.subTest(good=good):
                self.assertEqual(i18n.validate_code(good), good)


class BundleTest(unittest.TestCase):
    def test_en_bundle_has_no_missing(self):
        b = i18n.bundle("en")
        self.assertEqual(b["missing"], [], "英文包应覆盖全部基准键")

    def test_bundle_merges_base(self):
        """返回的是**合并后**的字典 —— 前端只查一张表。"""
        b = i18n.bundle("en")
        zh = json.loads((ROOT / "locale" / "zh.json").read_text(encoding="utf-8"))
        for k in (x for x in zh if not x.startswith("_")):
            self.assertIn(k, b["messages"], f"合并结果缺键 {k}")

    def test_unknown_language_falls_back_to_base(self):
        """请求不存在的语言不该报错 —— 回退基准语言，让界面还能用。"""
        b = i18n.bundle("xx-not-exist")
        self.assertEqual(b["code"], "xx-not-exist")
        # 字典应全是中文（基准）
        self.assertEqual(b["messages"].get("nav.overview"), "概览")

    def test_meta_not_leaked_into_messages(self):
        b = i18n.bundle("en")
        self.assertNotIn("_meta", b["messages"])


class CustomPackTest(unittest.TestCase):
    """自定义包可只写几个键，其余回退中文。"""

    def test_partial_custom_pack_overrides_only_its_keys(self):
        import tempfile
        from unittest import mock

        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "xx.json").write_text(
                json.dumps({"nav.overview": "Custom Overview"}), encoding="utf-8")
            with mock.patch.object(i18n, "custom_dir", return_value=tmp):
                b = i18n.bundle("xx")
                self.assertEqual(b["messages"]["nav.overview"], "Custom Overview")
                # 没覆盖的键回退基准
                self.assertEqual(b["messages"]["nav.settings"], "设置")
                self.assertIn("nav.settings", b["missing"])


class FrontendTest(unittest.TestCase):
    def test_t_returns_key_when_missing(self):
        """查不到键时原样返回键名。

        裸键名（`nav.overvew`）在界面上一眼可见，比「显示中文但其实是
        另一个键」更容易发现。
        """
        start = HTML.index("function t(key, params)")
        body = HTML[start:start + 700]
        self.assertIn("String(key", body, "缺键应回退键名本身")

    def test_apply_i18n_supports_data_attributes(self):
        start = HTML.index("function applyI18n(")
        body = HTML[start:start + 1400]
        for attr in ("data-i18n", "data-i18n-title",
                     "data-i18n-placeholder", "data-i18n-aria"):
            with self.subTest(attr=attr):
                self.assertIn(attr, body)

    def test_document_lang_follows_bundle(self):
        """`html[lang]` 必须跟着实际语言走 —— 影响读屏发音与断词。"""
        start = HTML.index("if (data.code) I18N.code = data.code;")
        self.assertTrue(start > 0, "应以后端返回的 code 为准")
        self.assertIn("document.documentElement.lang", HTML)

    def test_nav_entries_are_marked(self):
        for key in ("nav.overview", "nav.skills", "nav.mcp", "nav.dsh", "nav.settings"):
            with self.subTest(key=key):
                self.assertIn(f'data-i18n="{key}"', HTML)


class SnapshotIntegrationTest(unittest.TestCase):
    def test_snapshot_exposes_language(self):
        """快照必须带 settings.language，前端据此决定加载哪个包。"""
        src = (ROOT / "core" / "management_snapshot.py").read_text(encoding="utf-8")
        self.assertIn('"language"', src)

    def test_read_setting_falls_back(self):
        self.assertEqual(i18n.read_setting({}), "zh")
        self.assertEqual(i18n.read_setting({"settings": {}}), "zh")
        self.assertEqual(i18n.read_setting({"settings": {"language": "en"}}), "en")
        # 非法值回落，不抛
        self.assertEqual(
            i18n.read_setting({"settings": {"language": "../evil"}}), "zh")


class CliTest(unittest.TestCase):
    def test_flags_registered(self):
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        for flag in ('"--list-languages"', '"--locale-bundle"', '"--set-language"'):
            with self.subTest(flag=flag):
                self.assertIn(flag, parser)

    def test_rust_allowlist(self):
        rs = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
        for flag in ("--list-languages", "--locale-bundle", "--set-language"):
            with self.subTest(flag=flag):
                self.assertIn(f'"{flag}"', rs)


if __name__ == "__main__":
    unittest.main()
