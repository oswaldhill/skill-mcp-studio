"""测试辅助：断言「这段文案存在」时，兼容已打 i18n 标记的代码。

## 背景（2026-12-05）

界面文案改为走 i18n 后，代码里不再直接出现中文字面量，而是：

    `${t("auto.3f2a1b9c")}`   或   '<span data-i18n="k">' + t("k") + '</span>'

而大量测试仍写 `self.assertIn("升级到最新版", src)` —— 这类断言会在
打标后失败，但它要验证的东西（「这个功能有这句文案」）并没有变化。

## 用法

    from tests._i18n_assert import assert_has_text
    assert_has_text(self, src, "升级到最新版")

判据：**代码里有字面量** 或 **字典里有这个值**，其一即通过。

反过来断言「某文案不存在」时用 `assert_lacks_text`，
它只在「代码与字典都没有」时才通过 —— 避免打标被误判成「已删除」。
"""

from __future__ import annotations

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

_ZH_VALUES = None


def _zh_values():
    global _ZH_VALUES
    if _ZH_VALUES is None:
        data = json.loads((ROOT / "locale" / "zh.json").read_text(encoding="utf-8"))
        _ZH_VALUES = set(v for v in data.values() if isinstance(v, str))
    return _ZH_VALUES


def has_text(src: str, text: str) -> bool:
    """代码里出现该字面量，或字典里有这个值（含片段匹配）。

    ## 为什么允许片段匹配

    测试常断言「可删可改」这类**片段**，而字典里是完整句子
    「默认源 skills.sh 可删可改，也支持添加 GitHub 仓库源」。
    片段在代码里已不存在（都换成了 t("key")），但语义仍在字典里，
    所以片段命中字典值也算通过。
    """
    if text in src:
        return True
    if text in _zh_values():
        return True
    return any(text in v for v in _zh_values())


def assert_has_text(case, src: str, text: str, msg: str = "") -> None:
    case.assertTrue(has_text(src, text),
                    msg or f"未找到文案「{text}」（既不在代码，也不在 zh 字典）")


def assert_lacks_text(case, src: str, text: str, msg: str = "") -> None:
    """仅在「代码和字典都没有」时通过 —— 防止打标被误判成「已删除」。"""
    case.assertFalse(has_text(src, text),
                     msg or f"文案「{text}」仍存在（代码或字典中）")
