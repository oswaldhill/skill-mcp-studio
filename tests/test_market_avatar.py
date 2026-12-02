"""市场卡片头像：后端代理 + 本地缓存（2026-12-02）。

## 为什么不前端直连 GitHub

前端 CSP 是 `img-src 'self' data:`（见 `src-tauri/tauri.conf.json`）——
这是刻意的安全边界：webview 不直连任何外部域名。放宽它会带来两个问题：

* 用户 IP 暴露给图片托管方（每张卡片一次请求）
* 将来任何一个渲染缺陷都可能变成「往外发请求」的通道

所以由后端取图、落盘缓存，前端只读 `data:` URI。

## 三条安全约束

1. **只认 PNG/JPEG 魔数** —— 防止把 HTML 错误页当图片缓存下来
2. **单图上限 256KB** —— 防止超大响应撑爆磁盘
3. **owner 名白名单** —— 反向域名（`io.github.x`）不是 GitHub 用户名，
   直接拒绝，避免拼出无意义的 URL
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

import skill_market  # noqa: E402

HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")
TAURI_CONF = (ROOT / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8")


class OwnerValidationTest(unittest.TestCase):
    def test_rejects_reverse_domain(self):
        """`io.github.owner` 不是 GitHub 用户名 —— 必须拒绝而不是拼 URL。"""
        for bad in ("io.github.x", "a.b", "with.dot"):
            with self.subTest(bad=bad):
                self.assertEqual(skill_market.fetch_avatar(bad), "")

    def test_rejects_path_and_empty(self):
        for bad in ("", "a/b", "@", "name with space"):
            with self.subTest(bad=bad):
                self.assertEqual(skill_market.fetch_avatar(bad), "")


class SafetyTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.src = (ROOT / "core" / "skill_market.py").read_text(encoding="utf-8")

    def test_checks_image_magic_bytes(self):
        """必须校验 PNG/JPEG 魔数 —— 否则 HTML 错误页会被当图片缓存。"""
        # 源码里的字面写法含这两个转义序列
        self.assertIn("x89PNG", self.src, "应校验 PNG 魔数")
        self.assertIn("xff" + chr(92) + "xd8", self.src, "应校验 JPEG 魔数")

    def test_has_size_limit(self):
        self.assertIn("_AVATAR_MAX_BYTES", self.src)

    def test_returns_data_uri(self):
        """必须返回 data URI —— webview 的 img-src 只允许 'self' 与 data:。"""
        self.assertIn("data:", self.src)
        self.assertIn("base64", self.src)

    def test_has_ttl(self):
        self.assertIn("_AVATAR_TTL", self.src)

    def test_failure_returns_empty_not_raises(self):
        """取不到返回空串 —— 头像缺失不该让市场渲染失败。"""
        start = self.src.index("def fetch_avatar(")
        body = self.src[start:start + 2200]
        self.assertGreaterEqual(body.count('return ""'), 3)


class CspUnchangedTest(unittest.TestCase):
    """CSP 必须保持严格 —— 头像走后端代理，不需要放宽。"""

    def test_img_src_still_restricted(self):
        self.assertIn("img-src 'self' data:", TAURI_CONF,
                      "img-src 应保持 'self' data:，头像由后端代理")
        self.assertNotIn("github.com", TAURI_CONF,
                         "CSP 不应为头像放开外部域名")

    def test_connect_src_still_none(self):
        self.assertIn("connect-src 'none'", TAURI_CONF,
                      "前端不应直连网络；联网一律走后端 CLI")


class FrontendTest(unittest.TestCase):
    def test_uses_backend_avatar(self):
        """技能市场必须用后端返回的 avatar 字段，而不是自己拼 GitHub URL。"""
        start = HTML.index("function paintMarketResults(")
        body = HTML[start:start + 4000]
        self.assertIn("r.avatar", body)

    def test_avatar_falls_back_to_initial(self):
        """无图时回退首字母色块；有图时 onerror 也要能回退。"""
        start = HTML.index("function marketAvatar(")
        body = HTML[start:start + 1600]
        self.assertIn("data-initial", body, "应有色块兜底")
        self.assertIn("onerror", body, "图片加载失败应回退")


if __name__ == "__main__":
    unittest.main()
