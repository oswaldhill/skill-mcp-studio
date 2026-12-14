"""SSL 根证书兜底：`_ensure_ca_bundle()` 的行为。

## 为什么需要（2026-12-14）

python.org 的 framework 构建把 `openssl_cafile` 指向
`/Library/Frameworks/Python.framework/Versions/3.x/etc/openssl/cert.pem`，
而那个文件**不存在**。于是 `ssl.create_default_context()` 拿不到根证书，
所有 HTTPS 请求都以 `CERTIFICATE_VERIFY_FAILED` 失败。

真机表现：DSH 插件市场 / MCP 市场 / 技能市场 / AI 配置一律报「请求失败」、
退出码 2，而终端里同一个 URL 用 curl 却完全正常 —— 极易误判成网络故障。

本文件锁三条不变量：
1. 平台自带可用 CA 时**不干预**（Linux 上不该被强行改道到 certifi）；
2. 平台 CA 缺失时注入 `SSL_CERT_FILE`，且指向一个**真实存在**的文件；
3. 用户/上游已显式指定时**不覆盖**。
"""

import os
import ssl
import sys
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

import scan  # noqa: E402


def _paths(openssl_cafile: str):
    """构造一个最小的 verify-paths 替身。

    不用 `ssl.DefaultVerifyPaths` 真构造：它的签名随 Python 版本变化
    （3.13 起还要求 `openssl_cafile_env` / `openssl_capath_env`），
    而我们只关心 `openssl_cafile` 一个字段。
    """
    m = mock.Mock()
    m.openssl_cafile = openssl_cafile
    m.cafile = None
    m.capath = None
    return m


class EnsureCaBundleTest(unittest.TestCase):
    def setUp(self):
        self._saved = os.environ.get("SSL_CERT_FILE")

    def tearDown(self):
        if self._saved is None:
            os.environ.pop("SSL_CERT_FILE", None)
        else:
            os.environ["SSL_CERT_FILE"] = self._saved

    def test_does_not_override_when_platform_ca_exists(self):
        """平台默认 CA 可用时不注入 —— 否则会覆盖发行版自己的信任库。"""
        os.environ.pop("SSL_CERT_FILE", None)
        real = "/etc/ssl/cert.pem"
        if not os.path.exists(real):
            self.skipTest("本机没有 /etc/ssl/cert.pem，跳过")
        with mock.patch.object(ssl, "get_default_verify_paths", return_value=_paths(real)):
            scan._ensure_ca_bundle()
        self.assertNotIn(
            "SSL_CERT_FILE", os.environ,
            "平台已有可用 CA，不该再注入 SSL_CERT_FILE",
        )

    def test_injects_existing_bundle_when_platform_ca_missing(self):
        """平台 CA 缺失时注入，且指向真实存在的文件。"""
        os.environ.pop("SSL_CERT_FILE", None)
        with mock.patch.object(
            ssl, "get_default_verify_paths",
            return_value=_paths("/nonexistent/cert.pem"),
        ):
            scan._ensure_ca_bundle()

        injected = os.environ.get("SSL_CERT_FILE")
        self.assertIsNotNone(injected, "平台 CA 缺失时未注入 SSL_CERT_FILE")
        self.assertTrue(
            os.path.exists(injected),
            f"注入的 CA 路径不存在：{injected}",
        )

    def test_does_not_override_explicit_env(self):
        """用户/上游已指定 SSL_CERT_FILE 时不得覆盖。"""
        os.environ["SSL_CERT_FILE"] = "/custom/ca.pem"
        with mock.patch.object(
            ssl, "get_default_verify_paths",
            return_value=_paths("/nonexistent/cert.pem"),
        ):
            scan._ensure_ca_bundle()
        self.assertEqual(
            os.environ["SSL_CERT_FILE"], "/custom/ca.pem",
            "已显式指定的 SSL_CERT_FILE 被覆盖了",
        )


if __name__ == "__main__":
    unittest.main()
