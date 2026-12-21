#!/usr/bin/env python3
"""当前版本隐私泄露门禁。

只扫描当前工作树中的已跟踪文件和非忽略未跟踪文件，不读取 Git 历史，也不改写
任何提交。与 ``scripts/ci_parity.sh`` 的密钥扫描配合，专门拦截容易在文档、注释
与测试夹具中回流的隐私信息：

* 已知私有域名后缀、账户名和内部远端别名，通过 SHA-256 摘要匹配；
* 非示例域 / GitHub 机器地址的邮箱；
* 非通用占位的 ``/Users/<name>``、``/home/<name>`` 与 Windows 用户目录；
* PEM 私钥块和常见高置信度令牌形态。

规则中刻意只保存敏感值的 SHA-256 摘要，不保存明文，避免门禁自身再次泄露。
新增规则时在本地计算 ``hashlib.sha256(value.strip().lower().encode()).hexdigest()``
后把摘要加入对应集合，不要把明文提交进仓库。
"""

from __future__ import annotations

import argparse
import hashlib
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable, Sequence

ROOT = Path(__file__).resolve().parents[1]

# 已知私有域名后缀的 SHA-256 摘要（统一小写后计算）。
_BLOCKED_DOMAIN_SHA256 = frozenset(
    {
        "a19ac60875fdbc914bed3b4903c2d425dcac0f08e677b8aa232720ebc643422e",
        "e0c800d05d7a7c8e0c2a1226847c6f20aec4ad3dd7522d1888bcf831f52bc3a8",
        "005fcd6e226ad21ad733fca316a0f8a94cb19a33f328bfbd3bde022e6037f5b8",
    }
)

# 已知账户名 / 内部远端别名的 SHA-256 摘要（统一小写后计算）。
_BLOCKED_IDENTIFIER_SHA256 = frozenset(
    {
        "2b877f40fde4b5f182ddddacfcc7c3c007d4a3f22dd72b6fdbfc534504b3241e",
        "1c29654cf7bdd9a681b607a703f42236b6b06e0d40a5f7a2bf69c950e09be6e0",
        "910daa97a4052206954d9a34471078f0a82539d7fe9b4724bc381f8f4ce8468f",
        "5bc640a1d2be970e37277721bdeddf9b4c3414446ba390e3bc1afbaa981ea1ad",
        "f64701d0c95645a57ba25650fe3ebec65c0fb2c73dda433af73aa22981228613",
        "a6056b965f8e4384e0483c01b20732a740b99ab54e9a4df842eeb09267b9d13d",
        "d139c80c7dfeb9f96529c5716fc030dba805535d2a900a390be48c3420d0e7a6",
        "7dd80e045d793fadc988187e06527eec7212fb8120898a70a250001203ea2a63",
        "f75dea3be680aa3664e0eb64a9abc2a6f56cfd056c5bf40c929153fc6929c902",
    }
)

# 已知真实用户名的摘要，用于拦截 ``~/<name>/...``；公开 GitHub 句柄不在此集合。
_BLOCKED_HOME_USER_SHA256 = frozenset(
    {
        "3ee4c06d0e1c03de2ea3aeb869aa36844976ec07dd4959f848d9918699cd80cf",
        "2b877f40fde4b5f182ddddacfcc7c3c007d4a3f22dd72b6fdbfc534504b3241e",
    }
)

_ALLOWED_EMAIL_DOMAINS = frozenset({"example.com", "example.org", "example.net", "github.com"})
_ALLOWED_EMAIL_SUFFIXES = (
    ".example.com",
    ".example.org",
    ".example.net",
    ".example",
    ".test",
    ".invalid",
    ".localhost",
)
_ALLOWED_GITHUB_LOCAL_PARTS = frozenset({"git", "noreply"})
_ASSET_SUFFIXES = frozenset(
    {
        "png",
        "jpg",
        "jpeg",
        "gif",
        "webp",
        "svg",
        "ico",
        "icns",
        "pdf",
        "zip",
        "gz",
        "woff",
        "woff2",
        "ttf",
        "otf",
        "dmg",
        "exe",
        "msi",
        "deb",
        "rpm",
        "py",
        "js",
        "ts",
        "rs",
    }
)

# 允许在测试与文档中出现的通用占位用户名。
_ALLOWED_HOME_USERS = frozenset(
    {
        "x",
        "xyz",
        "you",
        "alice",
        "alicebob",
        "tester",
        "test",
        "u",
        "...",
        "example",
        "user",
        "username",
        "someone",
        "name",
        "runner",
        "yourname",
        "demo",
    }
)

SKIP_SUFFIX = (
    ".png",
    ".jpg",
    ".jpeg",
    ".gif",
    ".webp",
    ".ico",
    ".icns",
    ".pdf",
    ".zip",
    ".gz",
    ".woff",
    ".woff2",
    ".ttf",
    ".otf",
    ".dmg",
    ".exe",
    ".msi",
    ".deb",
    ".rpm",
    ".so",
    ".dylib",
    ".lock",
)

_DOMAIN_RE = re.compile(
    r"(?i)(?<![A-Za-z0-9@._-])"
    r"(?:[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\.)+[A-Za-z]{2,63}\b"
)
_EMAIL_RE = re.compile(r"(?i)\b([A-Za-z0-9._%+-]+)@([A-Za-z0-9.-]+\.[A-Za-z]{2,63})\b")
_IDENTIFIER_RE = re.compile(r"[A-Za-z0-9]+(?:[-_.][A-Za-z0-9]+)*")
_IDENTIFIER_SPLIT_RE = re.compile(r"[-_.]+")
_CAMEL_RE = re.compile(r"[A-Z]?[a-z]+|[A-Z]+(?![a-z])|\d+")
_UNIX_HOME_RE = re.compile(r"(?<![A-Za-z0-9_])/(?:Users|home)/([A-Za-z0-9._-]+)")
_WIN_HOME_RE = re.compile(r"(?i)\b[A-Za-z]:[\\/]+Users[\\/]+([A-Za-z0-9._-]+)")
_TILDE_HOME_RE = re.compile(r"(?<![\w])~/([A-Za-z0-9._-]+)")
_PRIVATE_KEY_RE = re.compile(
    r"-----BEGIN (?:RSA |EC |OPENSSH |DSA |PGP )?PRIVATE KEY-----"
)
_CREDENTIAL_TOKEN_RE = re.compile(
    r"\b(?:"
    r"github_pat_[A-Za-z0-9_]{20,}"
    r"|gh[pousr]_[A-Za-z0-9]{20,}"
    r"|AKIA[0-9A-Z]{16}"
    r"|xox[baprs]-[A-Za-z0-9-]{10,}"
    r"|AIza[0-9A-Za-z_-]{20,}"
    r")\b"
)
_JWT_RE = re.compile(
    r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b"
)


@dataclass(frozen=True)
class PrivacyPolicy:
    """可注入的隐私规则，便于在不写真实敏感值的前提下做单元测试。"""

    blocked_domain_hashes: frozenset[str] = _BLOCKED_DOMAIN_SHA256
    blocked_identifier_hashes: frozenset[str] = _BLOCKED_IDENTIFIER_SHA256
    blocked_home_user_hashes: frozenset[str] = _BLOCKED_HOME_USER_SHA256
    allowed_home_users: frozenset[str] = _ALLOWED_HOME_USERS


DEFAULT_POLICY = PrivacyPolicy()


@dataclass(frozen=True)
class Finding:
    """一处隐私问题；消息不包含命中的原始敏感值。"""

    path: str
    line: int
    kind: str
    message: str

    def __str__(self) -> str:
        return f"{self.path}:{self.line}: {self.message}"


def _sha256(value: str) -> str:
    return hashlib.sha256(value.strip().lower().encode("utf-8")).hexdigest()


def _domain_is_blocked(domain: str, policy: PrivacyPolicy) -> bool:
    labels = domain.rstrip(".").lower().split(".")
    for index in range(len(labels) - 1):
        suffix = ".".join(labels[index:])
        if _sha256(suffix) in policy.blocked_domain_hashes:
            return True
    return False


def _identifier_candidates(token: str) -> Iterable[str]:
    yield token.lower()
    for part in _IDENTIFIER_SPLIT_RE.split(token):
        if not part:
            continue
        yield part.lower()
        for piece in _CAMEL_RE.findall(part):
            if piece:
                yield piece.lower()


def _identifier_is_blocked(line: str, policy: PrivacyPolicy) -> bool:
    candidates: set[str] = set()
    for token in _IDENTIFIER_RE.findall(line):
        candidates.update(_identifier_candidates(token))
    return any(_sha256(candidate) in policy.blocked_identifier_hashes for candidate in candidates)


def _email_is_allowed(local_part: str, domain: str) -> bool:
    domain = domain.lower().rstrip(".")
    tld = domain.rsplit(".", 1)[-1]
    if tld in _ASSET_SUFFIXES:
        return True
    if domain in _ALLOWED_EMAIL_DOMAINS or domain.endswith(_ALLOWED_EMAIL_SUFFIXES):
        return True
    if domain == "github.com" and local_part.lower() in _ALLOWED_GITHUB_LOCAL_PARTS:
        return True
    return domain == "users.noreply.github.com"


def _home_user_is_allowed(raw_user: str, policy: PrivacyPolicy) -> bool:
    user = raw_user.strip()
    if user and set(user) != {"."}:
        user = user.rstrip(".")
    return not user or user.lower() in policy.allowed_home_users


def scan_text(
    text: str,
    *,
    path: str = "<text>",
    policy: PrivacyPolicy = DEFAULT_POLICY,
) -> list[Finding]:
    """扫描一段文本，返回不含原始敏感值的 finding 列表。"""
    findings: list[Finding] = []

    for line_no, line in enumerate(text.splitlines(), 1):
        kinds: set[str] = set()

        if _PRIVATE_KEY_RE.search(line):
            kinds.add("private-key")
        if _CREDENTIAL_TOKEN_RE.search(line) or _JWT_RE.search(line):
            kinds.add("credential-token")

        for match in _DOMAIN_RE.finditer(line):
            if _domain_is_blocked(match.group(0), policy):
                kinds.add("private-domain")
                break

        for match in _EMAIL_RE.finditer(line):
            if not _email_is_allowed(match.group(1), match.group(2)):
                kinds.add("personal-email")
                break

        for match in _UNIX_HOME_RE.finditer(line):
            if not _home_user_is_allowed(match.group(1), policy):
                kinds.add("private-home-path")
                break
        if "private-home-path" not in kinds:
            for match in _WIN_HOME_RE.finditer(line):
                if not _home_user_is_allowed(match.group(1), policy):
                    kinds.add("private-home-path")
                    break
        if "private-home-path" not in kinds and policy.blocked_home_user_hashes:
            for match in _TILDE_HOME_RE.finditer(line):
                if _sha256(match.group(1)) in policy.blocked_home_user_hashes:
                    kinds.add("private-home-path")
                    break

        if policy.blocked_identifier_hashes and _identifier_is_blocked(line, policy):
            kinds.add("private-identifier")

        messages = {
            "private-key": "疑似 PEM 私钥块",
            "credential-token": "疑似高置信度凭据或 JWT",
            "private-domain": "命中禁用私有域名（摘要匹配）",
            "personal-email": "疑似个人邮箱地址",
            "private-home-path": "非占位用户主目录路径",
            "private-identifier": "命中禁用账户或内部远端标识（摘要匹配）",
        }
        for kind in sorted(kinds):
            findings.append(Finding(path=path, line=line_no, kind=kind, message=messages[kind]))

    return findings


def repository_files(root: Path) -> list[str]:
    """返回已跟踪文件加未忽略的未跟踪文件，按路径排序。"""
    proc = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z", "-co", "--exclude-standard"],
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        detail = proc.stderr.decode("utf-8", errors="replace").strip()
        raise RuntimeError(detail or f"git ls-files 退出码 {proc.returncode}")
    paths = {
        item.decode("utf-8", errors="surrogateescape")
        for item in proc.stdout.split(b"\0")
        if item
    }
    return sorted(paths)


def scan_repository(root: Path = ROOT, policy: PrivacyPolicy = DEFAULT_POLICY) -> list[Finding]:
    """扫描当前工作树，不读取 Git 历史。"""
    findings: list[Finding] = []
    for rel in repository_files(root):
        if rel.lower().endswith(SKIP_SUFFIX):
            continue
        file_path = root / rel
        try:
            raw = file_path.read_bytes()
        except OSError:
            continue
        if b"\x00" in raw[:8000]:
            continue
        text = raw.decode("utf-8", errors="ignore")
        findings.extend(scan_text(text, path=rel, policy=policy))
    return findings


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="扫描当前工作树中的隐私泄露")
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="仓库根目录（默认当前仓库）",
    )
    args = parser.parse_args(argv)

    try:
        findings = scan_repository(args.root.resolve())
    except (OSError, RuntimeError) as exc:
        print(f"✗ 隐私门禁无法运行: {exc}", file=sys.stderr)
        return 2

    if findings:
        print("发现疑似隐私信息：", file=sys.stderr)
        for finding in findings:
            print(f"  - {finding}", file=sys.stderr)
        print(
            "  修法：私有域名改用 example.*，账户与远端改用通用占位，"
            "真实主目录改用 /Users/x 等占位；不要在此文件中写入明文敏感值。",
            file=sys.stderr,
        )
        return 1

    print("✓ 当前版本未发现私有域名、账户标识、个人邮箱、非占位主目录或私钥泄露")
    return 0


if __name__ == "__main__":
    sys.exit(main())
