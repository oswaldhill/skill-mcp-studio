"""当前版本隐私门禁回归测试。

测试夹具中的敏感样例一律在运行时拼接，避免测试源码自己触发隐私门禁。
"""

from __future__ import annotations

import hashlib
import re
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts"
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import check_privacy_leaks as privacy  # noqa: E402


def _digest(value: str) -> str:
    return hashlib.sha256(value.strip().lower().encode("utf-8")).hexdigest()


class PrivacyLeakGateTest(unittest.TestCase):
    """隐私门禁必须阻断已知敏感项与通用 PII，同时保持仓库当前版本干净。"""

    def test_repository_current_tree_is_clean(self) -> None:
        findings = privacy.scan_repository(ROOT)
        detail = "\n".join(str(item) for item in findings[:20])
        self.assertEqual([], findings, f"当前版本仍有隐私泄漏：\n{detail}")

    def test_default_policy_stores_only_sha256_digests(self) -> None:
        hashes = (
            privacy.DEFAULT_POLICY.blocked_domain_hashes
            | privacy.DEFAULT_POLICY.blocked_identifier_hashes
            | privacy.DEFAULT_POLICY.blocked_home_user_hashes
        )
        self.assertGreaterEqual(len(privacy.DEFAULT_POLICY.blocked_domain_hashes), 3)
        self.assertGreaterEqual(len(privacy.DEFAULT_POLICY.blocked_identifier_hashes), 5)
        self.assertGreaterEqual(len(privacy.DEFAULT_POLICY.blocked_home_user_hashes), 2)
        self.assertTrue(all(re.fullmatch(r"[0-9a-f]{64}", item) for item in hashes))

    def test_private_domain_suffix_matches_subdomains(self) -> None:
        base = ".".join(["private", "example"])
        policy = privacy.PrivacyPolicy(
            blocked_domain_hashes=frozenset({_digest(base)}),
            blocked_identifier_hashes=frozenset(),
        )
        sample = "https://" + ".".join(["api", "private", "example"]) + "/v1"
        findings = privacy.scan_text(sample, policy=policy)
        self.assertIn("private-domain", {item.kind for item in findings})

    def test_private_identifier_matches_words_domains_and_camel_case(self) -> None:
        term = "demo" + "account"
        policy = privacy.PrivacyPolicy(
            blocked_domain_hashes=frozenset(),
            blocked_identifier_hashes=frozenset({_digest(term)}),
        )
        samples = (
            "x " + term + " y",
            term + ".example",
            "prefix_" + term + "_suffix",
            "demo" + "Account",
        )
        for sample in samples:
            with self.subTest(sample=sample):
                findings = privacy.scan_text(sample, policy=policy)
                self.assertIn("private-identifier", {item.kind for item in findings})

    def test_personal_email_detected(self) -> None:
        sample = "someone" + "@" + "qq.com"
        findings = privacy.scan_text(sample)
        self.assertIn("personal-email", {item.kind for item in findings})

    def test_example_and_github_machine_emails_allowed(self) -> None:
        samples = (
            "dev" + "@" + "example.com",
            "git" + "@" + "github.com",
            "noreply" + "@" + "users.noreply.github.com",
        )
        for sample in samples:
            with self.subTest(sample=sample):
                self.assertEqual([], privacy.scan_text(sample))

    def test_non_placeholder_home_path_detected(self) -> None:
        sample = "/Us" + "ers/" + "realperson"
        findings = privacy.scan_text(sample)
        self.assertIn("private-home-path", {item.kind for item in findings})

    def test_tilde_home_directory_for_blocked_user_detected(self) -> None:
        user = "demo" + "user"
        policy = privacy.PrivacyPolicy(
            blocked_domain_hashes=frozenset(),
            blocked_identifier_hashes=frozenset(),
            blocked_home_user_hashes=frozenset({_digest(user)}),
        )
        findings = privacy.scan_text("~/" + user + "/project", policy=policy)
        self.assertIn("private-home-path", {item.kind for item in findings})

    def test_placeholder_home_paths_allowed(self) -> None:
        samples = (
            "/Users/alice",
            "/home/u",
            "C:" + "\\Users\\test",
            "~/.config/example",
            "~/projects/demo",
        )
        for sample in samples:
            with self.subTest(sample=sample):
                self.assertEqual([], privacy.scan_text(sample))

    def test_private_key_and_high_confidence_token_detected(self) -> None:
        samples = {
            "private-key": "-----BEGIN " + "PRIVATE KEY-----",
            "credential-token": "ghp" + "_" + "A" * 24,
        }
        for expected_kind, sample in samples.items():
            with self.subTest(kind=expected_kind):
                findings = privacy.scan_text(sample)
                self.assertIn(expected_kind, {item.kind for item in findings})

    def test_cli_passes_on_repository(self) -> None:
        proc = subprocess.run(
            [sys.executable, str(SCRIPTS / "check_privacy_leaks.py")],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=60,
        )
        self.assertEqual(0, proc.returncode, proc.stderr or proc.stdout)
        self.assertIn("未发现", proc.stdout)


if __name__ == "__main__":
    unittest.main()
